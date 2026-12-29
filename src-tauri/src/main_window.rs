//! The main window's life in the tray. Closing it hides the window and tells
//! WebView2 the page is hidden, so it trims memory. After ten minutes hidden
//! the window is destroyed, which ends its WebView2 processes; opening it
//! again then builds a new one, which starts on Overview.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::webview::Webview;
use tauri::{AppHandle, Manager, WebviewWindow, WebviewWindowBuilder};

pub const MAIN_WINDOW: &str = "main";

/// How long the hidden window is kept, so a quick reopen loses nothing.
const KEEP_HIDDEN: Duration = Duration::from_secs(10 * 60);
/// How long a destroyed window gets to give up its label.
const GONE_WAIT: Duration = Duration::from_secs(2);
const GONE_POLL: Duration = Duration::from_millis(20);

/// What the life cycle needs from the real window. Tests use a fake.
pub trait Shell: Send + Sync + 'static {
    fn exists(&self) -> bool;
    fn visible(&self) -> bool;
    /// Hides the window and lets WebView2 trim the hidden page.
    fn conceal(&self);
    /// Undoes `conceal`, then un-minimizes and focuses the window.
    fn reveal(&self);
    fn destroy(&self);
    /// Builds the window anew, still hidden, so it can't be closed before
    /// close-to-tray is listening. Never call it on the UI thread: building
    /// a webview there from an event handler deadlocks on Windows.
    fn build(&self);
}

pub struct MainWindow<S> {
    shell: S,
    /// Counts hides and shows. A pending destroy only goes ahead if nothing
    /// has happened since the hide that started it.
    turn: AtomicU64,
    /// Held while a window is being shown, built or destroyed, so a reopen
    /// never finds a half-destroyed window, nor builds two.
    busy: tokio::sync::Mutex<()>,
}

impl<S: Shell> MainWindow<S> {
    pub fn new(shell: S) -> Self {
        Self {
            shell,
            turn: AtomicU64::new(0),
            busy: tokio::sync::Mutex::new(()),
        }
    }

    /// Hides the window now. The returned future destroys it later, unless
    /// it is shown again first; the caller spawns it.
    pub fn hide(self: &Arc<Self>) -> impl Future<Output = ()> + Send + 'static {
        let turn = self.next_turn();
        self.shell.conceal();
        let this = Arc::clone(self);
        async move {
            tokio::time::sleep(KEEP_HIDDEN).await;
            this.free(turn).await;
        }
    }

    /// Shows the window, building it if it was destroyed. The turn is taken
    /// at once, so a destroy that is due can't slip in before the show runs.
    pub fn show(self: &Arc<Self>) -> impl Future<Output = ()> + Send + 'static {
        self.next_turn();
        let this = Arc::clone(self);
        async move {
            let _busy = this.busy.lock().await;
            if !this.shell.exists() {
                this.shell.build();
            }
            this.shell.reveal();
        }
    }

    async fn free(&self, turn: u64) {
        let _busy = self.busy.lock().await;
        let shown_since = self.turn.load(Ordering::SeqCst) != turn;
        if shown_since || !self.shell.exists() || self.shell.visible() {
            return;
        }
        self.shell.destroy();
        let waited = tokio::time::Instant::now();
        while self.shell.exists() && waited.elapsed() < GONE_WAIT {
            tokio::time::sleep(GONE_POLL).await;
        }
        tracing::info!("hidden main window closed to free memory");
    }

    fn next_turn(&self) -> u64 {
        self.turn.fetch_add(1, Ordering::SeqCst) + 1
    }
}

/// Whether an exit request must be refused. The last window closing (no exit
/// code) leaves NetScope in the tray; Tray > Quit carries a code.
pub fn stays_in_tray(code: Option<i32>) -> bool {
    code.is_none()
}

/// The real main window.
pub struct TauriShell(AppHandle);

pub type AppWindow = MainWindow<TauriShell>;

impl TauriShell {
    fn window(&self) -> Option<WebviewWindow> {
        self.0.get_webview_window(MAIN_WINDOW)
    }
}

fn warn_on(what: &str, result: tauri::Result<()>) {
    if let Err(e) = result {
        tracing::warn!(error = %e, "main window: cannot {what}");
    }
}

impl Shell for TauriShell {
    fn exists(&self) -> bool {
        self.window().is_some()
    }

    fn visible(&self) -> bool {
        // Unknown counts as visible: never destroy a window on a guess.
        self.window()
            .is_some_and(|w| w.is_visible().unwrap_or(true))
    }

    fn conceal(&self) {
        let Some(window) = self.window() else {
            return;
        };
        warn_on("hide", window.hide());
        // Hiding the window alone leaves the page "visible" to WebView2.
        let page: &Webview = window.as_ref();
        warn_on("hide the page", page.hide());
        set_low_memory(&window, true);
    }

    fn reveal(&self) {
        let Some(window) = self.window() else {
            return;
        };
        set_low_memory(&window, false);
        let page: &Webview = window.as_ref();
        warn_on("show the page", page.show());
        warn_on("show", window.show());
        let _ = window.unminimize();
        let _ = window.set_focus();
    }

    fn destroy(&self) {
        if let Some(window) = self.window() {
            warn_on("destroy", window.destroy());
        }
    }

    fn build(&self) {
        let Some(config) = self
            .0
            .config()
            .app
            .windows
            .iter()
            .find(|w| w.label == MAIN_WINDOW)
        else {
            tracing::error!("no main window in the config");
            return;
        };
        let built = WebviewWindowBuilder::from_config(&self.0, config)
            .and_then(|b| b.visible(false).build());
        if let Err(e) = built {
            tracing::error!(error = %e, "could not rebuild the main window");
        }
    }
}

/// Asks WebView2 to keep this page's memory low, or back to normal.
fn set_low_memory(window: &WebviewWindow, low: bool) {
    #[cfg(windows)]
    warn_on(
        "set the memory level",
        window.with_webview(move |webview| {
            if let Err(e) = webview2::set_low_memory(&webview, low) {
                // Runtimes too old for this just keep their memory.
                tracing::debug!(error = %e, "WebView2 memory level not set");
            }
        }),
    );
    #[cfg(not(windows))]
    let _ = (window, low);
}

#[cfg(windows)]
mod webview2 {
    use tauri::webview::PlatformWebview;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use windows62::core::Interface;

    pub(super) fn set_low_memory(
        webview: &PlatformWebview,
        low: bool,
    ) -> windows62::core::Result<()> {
        let level = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        // SAFETY: plain COM calls on interfaces wry hands out, made on the UI
        // thread that owns them (`with_webview` runs us there).
        unsafe {
            webview
                .controller()
                .CoreWebView2()?
                .cast::<ICoreWebView2_19>()?
                .SetMemoryUsageTargetLevel(level)
        }
    }
}

/// Manages the main window's life; call once, early in setup.
pub fn manage(app: &AppHandle) {
    app.manage(Arc::new(MainWindow::new(TauriShell(app.clone()))));
}

/// Shows and focuses the main window, building it if it was freed.
pub fn show(app: &AppHandle) {
    if let Some(main) = app.try_state::<Arc<AppWindow>>() {
        tauri::async_runtime::spawn(main.show());
    }
}

/// Close-to-tray: hides the main window and frees it later.
pub fn hide(app: &AppHandle) {
    if let Some(main) = app.try_state::<Arc<AppWindow>>() {
        tauri::async_runtime::spawn(main.hide());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::lock;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        exists: Mutex<bool>,
        visible: Mutex<bool>,
        log: Mutex<Vec<&'static str>>,
    }

    impl Fake {
        fn set(&self, what: &'static str, exists: bool, visible: bool) {
            *lock(&self.exists) = exists;
            *lock(&self.visible) = visible;
            lock(&self.log).push(what);
        }
    }

    impl Shell for Fake {
        fn exists(&self) -> bool {
            *lock(&self.exists)
        }
        fn visible(&self) -> bool {
            *lock(&self.visible)
        }
        fn conceal(&self) {
            self.set("conceal", true, false);
        }
        fn reveal(&self) {
            self.set("reveal", true, true);
        }
        fn destroy(&self) {
            self.set("destroy", false, false);
        }
        fn build(&self) {
            self.set("build", true, false);
        }
    }

    fn open_window() -> Arc<MainWindow<Fake>> {
        let main = Arc::new(MainWindow::new(Fake::default()));
        *lock(&main.shell.exists) = true;
        *lock(&main.shell.visible) = true;
        main
    }

    fn log(main: &MainWindow<Fake>) -> Vec<&'static str> {
        lock(&main.shell.log).clone()
    }

    const MINUTE: Duration = Duration::from_secs(60);

    #[tokio::test(start_paused = true)]
    async fn a_window_left_in_the_tray_is_destroyed_after_ten_minutes_and_rebuilt_on_open() {
        let main = open_window();
        tokio::spawn(main.hide());
        assert_eq!(log(&main), ["conceal"], "hidden at once");
        tokio::time::sleep(9 * MINUTE).await;
        assert_eq!(log(&main), ["conceal"], "kept for a quick reopen");
        tokio::time::sleep(2 * MINUTE).await;
        assert_eq!(log(&main), ["conceal", "destroy"]);
        main.show().await;
        assert_eq!(log(&main), ["conceal", "destroy", "build", "reveal"]);
        assert!(main.shell.visible(), "built hidden, then shown");
    }

    #[tokio::test(start_paused = true)]
    async fn reopening_within_ten_minutes_keeps_the_window() {
        let main = open_window();
        tokio::spawn(main.hide());
        tokio::time::sleep(5 * MINUTE).await;
        main.show().await;
        tokio::time::sleep(20 * MINUTE).await;
        assert_eq!(log(&main), ["conceal", "reveal"]);
    }

    #[tokio::test(start_paused = true)]
    async fn hiding_again_starts_the_ten_minutes_over() {
        let main = open_window();
        tokio::spawn(main.hide());
        tokio::time::sleep(8 * MINUTE).await;
        main.show().await;
        tokio::spawn(main.hide());
        tokio::time::sleep(5 * MINUTE).await;
        assert_eq!(log(&main), ["conceal", "reveal", "conceal"]);
        tokio::time::sleep(6 * MINUTE).await;
        assert_eq!(log(&main).last(), Some(&"destroy"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_show_asked_for_just_before_the_destroy_wins() {
        let main = open_window();
        let free_later = main.hide();
        let show = main.show(); // asked for, not yet run
        free_later.await;
        show.await;
        assert_eq!(log(&main), ["conceal", "reveal"]);
    }

    #[tokio::test(start_paused = true)]
    async fn two_opens_in_a_row_build_one_window() {
        let main = open_window();
        main.hide().await;
        let (first, second) = (main.show(), main.show());
        tokio::join!(first, second);
        assert_eq!(
            log(&main),
            ["conceal", "destroy", "build", "reveal", "reveal"]
        );
    }

    #[test]
    fn only_a_quit_with_a_code_ends_the_app() {
        assert!(stays_in_tray(None));
        assert!(!stays_in_tray(Some(0)));
    }
}
