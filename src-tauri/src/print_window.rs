//! The real Save dialog and the real printer: the hidden `print` window,
//! WebView2's `PrintToPdf`, and the system print dialog as the fallback.
//! Tests use fakes; nothing here runs under `cargo test`.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use crate::export::{PdfPrinter, PrintJob, ReportsState, SaveDialog};
use crate::main_window::MAIN_WINDOW;
use crate::pdf::{print_to_pdf, PdfError, A4};
use crate::state::{lock, AppState};

const PRINT_LABEL: &str = "print";
/// How long the print window gets to render before it says it's ready.
const READY_WAIT: Duration = Duration::from_secs(15);
/// How long an earlier print window gets to go away.
const CLOSE_WAIT: Duration = Duration::from_secs(2);
const CLOSE_POLL: Duration = Duration::from_millis(20);

/// The native Save dialog, starting in Documents, over the main window.
pub struct NativeDialog(AppHandle);

impl NativeDialog {
    pub fn new(app: AppHandle) -> Self {
        Self(app)
    }
}

impl SaveDialog for NativeDialog {
    fn pick(&self, default_name: &str, ext: &str) -> Option<PathBuf> {
        let mut dialog = self
            .0
            .dialog()
            .file()
            .set_file_name(default_name)
            .add_filter(ext.to_uppercase(), &[ext]);
        match self.0.path().document_dir() {
            Ok(dir) => dialog = dialog.set_directory(dir),
            Err(e) => tracing::warn!(error = %e, "no Documents folder"),
        }
        if let Some(main) = self.0.get_webview_window(MAIN_WINDOW) {
            dialog = dialog.set_parent(&main);
        }
        dialog.blocking_save_file()?.into_path().ok()
    }
}

/// One export's printer. It renders in a hidden `print` window, saves through
/// `PrintToPdf`, and falls back to the system print dialog in the window it
/// built itself, never in one an earlier export left open.
pub struct WindowPrinter {
    app: AppHandle,
    /// The window this export built, until it is closed.
    built: Mutex<Option<WebviewWindow>>,
    /// The ready signal `print` stopped waiting for; the fallback waits on it
    /// again, so a page that hasn't rendered is never printed.
    unready: Mutex<Option<oneshot::Receiver<bool>>>,
}

impl WindowPrinter {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            built: Mutex::new(None),
            unready: Mutex::new(None),
        }
    }

    fn reports(&self) -> &ReportsState {
        &self.app.state::<AppState>().inner().reports
    }

    /// Closes a `print` window left open (say, an earlier fallback) and
    /// waits until its label is free.
    async fn close_old_window(&self) -> Result<(), PdfError> {
        let Some(old) = self.app.get_webview_window(PRINT_LABEL) else {
            return Ok(());
        };
        // Destroy, not close: no close-requested round trip. One already
        // being destroyed may refuse; waiting for the label still tells.
        if let Err(e) = old.destroy() {
            tracing::warn!(error = %e, "earlier print window not destroyed");
        }
        let waited = Instant::now();
        while self.app.get_webview_window(PRINT_LABEL).is_some() {
            if waited.elapsed() > CLOSE_WAIT {
                return Err(PdfError::Failed(
                    "the earlier print window did not close".to_string(),
                ));
            }
            tokio::time::sleep(CLOSE_POLL).await;
        }
        Ok(())
    }

    /// Stores the job, arms the ready signal and builds the hidden window.
    async fn open(
        &self,
        job: PrintJob,
    ) -> Result<(WebviewWindow, oneshot::Receiver<bool>), PdfError> {
        self.close_old_window().await?;
        let reports = self.reports();
        reports.set_job(job);
        let ready = reports.expect_ready();
        let window = WebviewWindowBuilder::new(
            &self.app,
            PRINT_LABEL,
            WebviewUrl::App("index.html?print=1".into()),
        )
        .title("NetScope")
        .visible(false)
        .focused(false)
        .skip_taskbar(true)
        .inner_size(794.0, 1123.0)
        .build()
        .map_err(|e| PdfError::Failed(e.to_string()))?;
        *lock(&self.built) = Some(window.clone());
        Ok((window, ready))
    }

    /// Closes the window this export built, if any.
    fn close_built(&self) {
        if let Some(window) = lock(&self.built).take() {
            if let Err(e) = window.destroy() {
                tracing::warn!(error = %e, "print window not closed");
            }
        }
    }
}

/// Waits for the print window to say it has rendered. `NothingToPrint` when
/// it says it had no job; `NotReady` when it says nothing in time.
async fn wait_ready(ready: &mut oneshot::Receiver<bool>) -> Result<(), PdfError> {
    match tokio::time::timeout(READY_WAIT, ready).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err(PdfError::NothingToPrint),
        _ => Err(PdfError::NotReady),
    }
}

/// Whether a `PrintToPdf` failure leaves the window unfit for the fallback:
/// after a timeout the print may still be running in it (it can't be
/// cancelled), so the dialog must come from a fresh window.
fn retires_window(e: &PdfError) -> bool {
    matches!(e, PdfError::TimedOut)
}

/// Shows the print window and opens the system print dialog in it.
fn show_print_dialog(window: &WebviewWindow) -> Result<(), String> {
    window
        .set_skip_taskbar(false)
        .and_then(|()| window.show())
        .and_then(|()| window.set_focus())
        .and_then(|()| window.eval("window.print()"))
        .map_err(|e| e.to_string())
}

impl PdfPrinter for WindowPrinter {
    fn print(
        &self,
        job: PrintJob,
        path: PathBuf,
    ) -> Pin<Box<dyn Future<Output = Result<(), PdfError>> + Send + '_>> {
        Box::pin(async move {
            let (window, mut ready) = self.open(job).await?;
            match wait_ready(&mut ready).await {
                Ok(()) => {}
                Err(PdfError::NotReady) => {
                    // Kept: the fallback waits on it once more.
                    *lock(&self.unready) = Some(ready);
                    return Err(PdfError::NotReady);
                }
                // No fallback follows: nothing to show the user.
                Err(e) => {
                    self.close_built();
                    return Err(e);
                }
            }
            if let Err(e) = print_to_pdf(&window, &path, A4).await {
                if retires_window(&e) {
                    // The fallback then builds a fresh window, job set anew.
                    self.close_built();
                }
                return Err(e);
            }
            self.close_built();
            Ok(())
        })
    }

    fn fallback(
        &self,
        job: PrintJob,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            // Only the window this export built. Without one (never built, or
            // closed after a PrintToPdf timeout), build it; that fails
            // cleanly while an earlier window still holds the label.
            let built = lock(&self.built).clone();
            let (window, pending) = match built {
                Some(window) => {
                    let pending = lock(&self.unready).take();
                    (window, pending)
                }
                None => {
                    let (window, ready) = self.open(job).await.map_err(|e| e.to_string())?;
                    (window, Some(ready))
                }
            };
            // The page hasn't said it rendered: wait again rather than print
            // a blank or half-drawn page.
            if let Some(mut ready) = pending {
                if let Err(e) = wait_ready(&mut ready).await {
                    self.close_built();
                    return Err(format!("the print window never rendered: {e}"));
                }
            }
            let shown = show_print_dialog(&window);
            if shown.is_err() {
                self.close_built();
            }
            // From here the window is the user's: closing it ends the job.
            shown
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_page_saying_it_rendered_is_ready() {
        let (tx, mut rx) = oneshot::channel();
        tx.send(true).unwrap();
        assert!(wait_ready(&mut rx).await.is_ok());
    }

    #[tokio::test]
    async fn a_page_that_never_answers_is_not_ready() {
        let (tx, mut rx) = oneshot::channel::<bool>();
        drop(tx);
        assert!(matches!(wait_ready(&mut rx).await, Err(PdfError::NotReady)));
    }

    #[test]
    fn only_a_print_to_pdf_timeout_retires_the_window() {
        assert!(retires_window(&PdfError::TimedOut));
        assert!(!retires_window(&PdfError::Failed("E_FAIL".into())));
        assert!(!retires_window(&PdfError::NotWebView2));
    }

    #[tokio::test]
    async fn a_page_with_nothing_to_print_is_not_printed() {
        let (tx, mut rx) = oneshot::channel();
        tx.send(false).unwrap();
        assert!(matches!(
            wait_ready(&mut rx).await,
            Err(PdfError::NothingToPrint)
        ));
    }
}
