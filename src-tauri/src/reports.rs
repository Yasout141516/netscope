//! The ISP report and the device inventory: reads for the Reports screen, and
//! their export as PDF or CSV.
//!
//! Logs carry counts, durations and error codes only, never the provider name,
//! device names or file paths.

use std::fs::OpenOptions;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use specta::Type;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use netscope_core::model::Profile;
use netscope_core::monitor::system_clock;
use netscope_core::report::{inventory_csv, IspReport, ReportRequest};
use netscope_core::store::{DeviceList, StoreError};

use crate::commands::{
    require_network, COULDNT_READ, KEY_ISP_NAME, MAX_TZ_OFFSET_MIN, NO_NETWORK_YET,
};
use crate::pdf::{print_to_pdf, PdfError, A4};
use crate::state::{AppState, ReportsState};

const COULDNT_READ_DEVICES: &str = "Couldn't read devices.";
pub const INVENTORY_NOT_HOME: &str = "Inventory is available on networks you've marked as home.";
pub const EXPORT_RUNNING: &str = "An export is already running.";
const COULDNT_SAVE_PDF: &str = "Couldn't save the PDF:";
const COULDNT_SAVE_CSV: &str = "Couldn't save the CSV:";
const ISP_REPORT_NAME: &str = "NetScope ISP report";
const INVENTORY_NAME: &str = "NetScope inventory";
const PRINT_LABEL: &str = "print";
/// How long the print window gets to render before it says it's ready.
const READY_WAIT: Duration = Duration::from_secs(15);
/// How long an earlier print window gets to go away.
const CLOSE_WAIT: Duration = Duration::from_secs(2);
const CLOSE_POLL: Duration = Duration::from_millis(20);

/// What the print window renders. Only ever sent to the UI.
#[derive(Serialize, Type, Clone)]
pub enum PrintJob {
    Isp(IspReport),
    Inventory { list: DeviceList, generated_ms: i64 },
}

/// `PrintDialog`: saving directly failed and the print window is showing the
/// system print dialog instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
pub enum ExportOutcome {
    Saved,
    Cancelled,
    PrintDialog,
}

/// Asks where to save. Blocking; it is only ever called on a blocking thread.
pub trait SaveDialog: Send + Sync {
    /// `None` when the user cancels.
    fn pick(&self, default_name: &str, ext: &str) -> Option<PathBuf>;
}

/// Renders a job to a PDF file, or shows it in the system print dialog.
pub trait PdfPrinter: Send + Sync {
    fn print(
        &self,
        job: PrintJob,
        path: PathBuf,
    ) -> Pin<Box<dyn Future<Output = Result<(), PdfError>> + Send + '_>>;
    fn fallback(&self, job: PrintJob) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

/// Saves `job` as a PDF where the user picks. One export at a time.
pub async fn export_pdf_impl(
    state: &AppState,
    dialog: Arc<dyn SaveDialog>,
    printer: &dyn PdfPrinter,
    job: PrintJob,
    default_name: &str,
) -> Result<ExportOutcome, String> {
    let _busy = state
        .reports
        .try_begin()
        .ok_or_else(|| EXPORT_RUNNING.to_string())?;
    let Some(path) = pick(dialog, default_name, "pdf").await else {
        return Ok(ExportOutcome::Cancelled);
    };
    // A path that can't be written is the user's to fix; the print dialog
    // wouldn't help. The probe also leaves the file for PrintToPdf to fill.
    if let Err(e) = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)
    {
        tracing::warn!(kind = ?e.kind(), "pdf export: path not writable");
        return Err(format!("{COULDNT_SAVE_PDF} {e}"));
    }
    let started = Instant::now();
    match printer.print(job.clone(), path.clone()).await {
        Ok(()) => {
            tracing::info!(elapsed = ?started.elapsed(), "pdf export saved");
            Ok(ExportOutcome::Saved)
        }
        Err(e) => {
            tracing::warn!(error = %e, elapsed = ?started.elapsed(), "pdf export failed; showing the print dialog");
            remove_if_empty(&path);
            printer.fallback(job).await;
            Ok(ExportOutcome::PrintDialog)
        }
    }
}

/// Saves the inventory as CSV where the user picks. One export at a time.
/// `tz_offset_min` is clamped to ±840.
pub async fn export_csv_impl(
    state: &AppState,
    dialog: Arc<dyn SaveDialog>,
    tz_offset_min: i32,
) -> Result<ExportOutcome, String> {
    let _busy = state
        .reports
        .try_begin()
        .ok_or_else(|| EXPORT_RUNNING.to_string())?;
    let tz_offset_min = tz_offset_min.clamp(-MAX_TZ_OFFSET_MIN, MAX_TZ_OFFSET_MIN);
    // The Home gate, before asking where to save.
    let list = get_inventory_impl(state).await?;
    let Some(path) = pick(dialog, &default_name(INVENTORY_NAME, "csv"), "csv").await else {
        return Ok(ExportOutcome::Cancelled);
    };
    let csv = inventory_csv(&list.devices, tz_offset_min);
    std::fs::write(&path, csv).map_err(|e| {
        tracing::warn!(kind = ?e.kind(), "csv export: write failed");
        format!("{COULDNT_SAVE_CSV} {e}")
    })?;
    tracing::info!(devices = list.devices.len(), "csv export saved");
    Ok(ExportOutcome::Saved)
}

/// The print window's job, handed over once.
pub fn get_print_job_impl(state: &AppState) -> Option<PrintJob> {
    state.reports.take_job()
}

/// The print window has rendered its job.
pub fn print_ready_impl(state: &AppState) {
    state.reports.ready();
}

/// `{stem} YYYY-MM-DD.{ext}`, with today's local date.
fn default_name(stem: &str, ext: &str) -> String {
    format!("{stem} {}.{ext}", chrono::Local::now().format("%Y-%m-%d"))
}

/// Runs the Save dialog on a blocking thread; it blocks until the user answers.
async fn pick(
    dialog: Arc<dyn SaveDialog>,
    default_name: &str,
    ext: &'static str,
) -> Option<PathBuf> {
    let name = default_name.to_string();
    tokio::task::spawn_blocking(move || dialog.pick(&name, ext))
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "save dialog task failed");
            None
        })
}

/// Takes away the probe file a failed print left empty.
fn remove_if_empty(path: &Path) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() == 0) {
        if let Err(e) = std::fs::remove_file(path) {
            tracing::warn!(kind = ?e.kind(), "pdf export: empty file not removed");
        }
    }
}

/// The native Save dialog, starting in Documents, over the main window.
struct NativeDialog(AppHandle);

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
        if let Some(main) = self.0.get_webview_window("main") {
            dialog = dialog.set_parent(&main);
        }
        dialog.blocking_save_file()?.into_path().ok()
    }
}

/// Renders in the hidden `print` window and saves through WebView2's
/// `PrintToPdf`; falls back to the window's own print dialog.
struct WindowPrinter(AppHandle);

impl WindowPrinter {
    fn reports(&self) -> &ReportsState {
        &self.0.state::<AppState>().inner().reports
    }

    /// Closes a `print` window left open (say, an earlier fallback) and
    /// waits until its label is free.
    async fn close_print_window(&self) -> Result<(), PdfError> {
        let Some(old) = self.0.get_webview_window(PRINT_LABEL) else {
            return Ok(());
        };
        // Destroy, not close: no close-requested round trip.
        old.destroy().map_err(|e| PdfError::Failed(e.to_string()))?;
        let waited = Instant::now();
        while self.0.get_webview_window(PRINT_LABEL).is_some() {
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
    async fn open_print_window(
        &self,
        job: PrintJob,
    ) -> Result<(WebviewWindow, oneshot::Receiver<()>), PdfError> {
        self.close_print_window().await?;
        let reports = self.reports();
        reports.set_job(job);
        let ready = reports.expect_ready();
        let window = WebviewWindowBuilder::new(
            &self.0,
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
        Ok((window, ready))
    }
}

/// Shows the print window and opens the system print dialog in it.
fn show_print_dialog(window: &WebviewWindow) {
    let shown = window
        .set_skip_taskbar(false)
        .and_then(|()| window.show())
        .and_then(|()| window.set_focus())
        .and_then(|()| window.eval("window.print()"));
    if let Err(e) = shown {
        tracing::warn!(error = %e, "print dialog not shown");
    }
}

impl PdfPrinter for WindowPrinter {
    fn print(
        &self,
        job: PrintJob,
        path: PathBuf,
    ) -> Pin<Box<dyn Future<Output = Result<(), PdfError>> + Send + '_>> {
        Box::pin(async move {
            let (window, ready) = self.open_print_window(job).await?;
            if !matches!(tokio::time::timeout(READY_WAIT, ready).await, Ok(Ok(()))) {
                return Err(PdfError::TimedOut);
            }
            print_to_pdf(&window, &path, A4).await?;
            if let Err(e) = window.destroy() {
                tracing::warn!(error = %e, "print window not closed");
            }
            Ok(())
        })
    }

    fn fallback(&self, job: PrintJob) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            // Still open after a timeout or a failed print: reuse it.
            if let Some(window) = self.0.get_webview_window(PRINT_LABEL) {
                show_print_dialog(&window);
                return;
            }
            let (window, ready) = match self.open_print_window(job).await {
                Ok(opened) => opened,
                Err(e) => {
                    tracing::warn!(error = %e, "print window not opened");
                    return;
                }
            };
            // The export's lock ends here; the window shows once it has
            // rendered, or after the wait whatever it shows.
            tauri::async_runtime::spawn(async move {
                let _ = tokio::time::timeout(READY_WAIT, ready).await;
                show_print_dialog(&window);
            });
        })
    }
}

async fn export_pdf(
    app: &AppHandle,
    state: &AppState,
    job: PrintJob,
    stem: &str,
) -> Result<ExportOutcome, String> {
    export_pdf_impl(
        state,
        Arc::new(NativeDialog(app.clone())),
        &WindowPrinter(app.clone()),
        job,
        &default_name(stem, "pdf"),
    )
    .await
}

#[tauri::command]
pub async fn export_isp_pdf(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    req: ReportRequest,
) -> Result<ExportOutcome, String> {
    let report = get_isp_report_impl(&state, req).await?;
    export_pdf(&app, &state, PrintJob::Isp(report), ISP_REPORT_NAME).await
}

#[tauri::command]
pub async fn export_inventory_pdf(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<ExportOutcome, String> {
    let list = get_inventory_impl(&state).await?;
    let job = PrintJob::Inventory {
        list,
        generated_ms: system_clock()(),
    };
    export_pdf(&app, &state, job, INVENTORY_NAME).await
}

#[tauri::command]
pub async fn export_inventory_csv(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    tz_offset_min: i32,
) -> Result<ExportOutcome, String> {
    export_csv_impl(&state, Arc::new(NativeDialog(app)), tz_offset_min).await
}

#[tauri::command]
pub fn get_print_job(state: tauri::State<'_, AppState>) -> Option<PrintJob> {
    get_print_job_impl(&state)
}

#[tauri::command]
pub fn print_ready(state: tauri::State<'_, AppState>) {
    print_ready_impl(&state);
}

/// The ISP report for the current network. `tz_offset_min` is clamped to
/// ±840. The provider's name is included only when one is set.
pub async fn get_isp_report_impl(
    state: &AppState,
    mut req: ReportRequest,
) -> Result<IspReport, String> {
    let id = require_network(state)?;
    req.tz_offset_min = req
        .tz_offset_min
        .clamp(-MAX_TZ_OFFSET_MIN, MAX_TZ_OFFSET_MIN);
    let provider = state
        .reads
        .settings()
        .await
        .remove(KEY_ISP_NAME)
        .filter(|n| !n.is_empty());
    match state
        .reads
        .isp_report(&id, req, provider, system_clock()())
        .await
    {
        Ok(r) => Ok(r),
        // A new network is announced before its first batch is written.
        Err(StoreError::NotFound) => Err(NO_NETWORK_YET.to_string()),
        Err(e) => {
            tracing::warn!(error = %e, "report read failed");
            Err(COULDNT_READ.to_string())
        }
    }
}

/// The device list for the current network, only while it is marked Home.
pub async fn get_inventory_impl(state: &AppState) -> Result<DeviceList, String> {
    let id = require_network(state)?;
    // The same status the devices gate reads.
    let home = state.network_status().is_some_and(|n| {
        n.network_id.as_deref() == Some(id.as_str()) && n.profile == Profile::Home
    });
    if !home {
        return Err(INVENTORY_NOT_HOME.to_string());
    }
    // The gated id, not whatever is current by now.
    state
        .reads
        .devices(&id, system_clock()())
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "device read failed");
            COULDNT_READ_DEVICES.to_string()
        })
}

#[tauri::command]
pub async fn get_isp_report(
    state: tauri::State<'_, AppState>,
    req: ReportRequest,
) -> Result<IspReport, String> {
    get_isp_report_impl(&state, req).await
}

#[tauri::command]
pub async fn get_inventory(state: tauri::State<'_, AppState>) -> Result<DeviceList, String> {
    get_inventory_impl(&state).await
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use netscope_core::discover::fake::{ip, mac, FakeLan, FakeNames, FakePorts, GW};
    use netscope_core::discover::scan::ScanDeps;
    use netscope_core::discover::SweepScope;
    use netscope_core::store::{open_store, ReadPool};
    use tokio::sync::Notify;

    use super::*;
    use crate::events::NetworkChanged;
    use crate::test_support::HomeIface;

    fn state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("netscope.db");
        let (writer, _) = open_store(&path, 0).unwrap();
        let state = AppState::new(ReadPool::open(&path).unwrap(), Arc::new(writer));
        (dir, state)
    }

    fn status(id: &str, profile: Profile) -> NetworkChanged {
        NetworkChanged {
            network_id: Some(id.into()),
            label: "Home Wi-Fi".into(),
            profile,
            vpn: false,
            identity_fallback: false,
        }
    }

    #[tokio::test]
    async fn inventory_is_refused_on_a_network_that_is_not_home() {
        let (_dir, state) = state();
        assert_eq!(
            get_inventory_impl(&state).await.unwrap_err(),
            NO_NETWORK_YET
        );
        state.set_current_network(Some("a".into()));
        // No status yet, a status of another network, and every other profile.
        assert_eq!(
            get_inventory_impl(&state).await.unwrap_err(),
            INVENTORY_NOT_HOME
        );
        state.set_network_status(status("b", Profile::Home));
        assert_eq!(
            get_inventory_impl(&state).await.unwrap_err(),
            INVENTORY_NOT_HOME
        );
        for p in [Profile::Unknown, Profile::NotMine] {
            state.set_network_status(status("a", p));
            assert_eq!(
                get_inventory_impl(&state).await.unwrap_err(),
                INVENTORY_NOT_HOME
            );
        }
        assert_eq!(
            INVENTORY_NOT_HOME,
            "Inventory is available on networks you've marked as home."
        );
        state.set_network_status(status("a", Profile::Home));
        assert!(get_inventory_impl(&state).await.unwrap().devices.is_empty());
    }

    // ---- Export ----

    /// Answers every Save dialog with `answer` and records what it was asked.
    struct FakeDialog {
        answer: Option<PathBuf>,
        asked: Mutex<Vec<(String, String)>>,
    }

    impl FakeDialog {
        fn answering(answer: Option<PathBuf>) -> Arc<Self> {
            Arc::new(Self {
                answer,
                asked: Mutex::default(),
            })
        }
        fn asked(&self) -> Vec<(String, String)> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl SaveDialog for FakeDialog {
        fn pick(&self, default_name: &str, ext: &str) -> Option<PathBuf> {
            self.asked
                .lock()
                .unwrap()
                .push((default_name.to_string(), ext.to_string()));
            self.answer.clone()
        }
    }

    /// Writes a stand-in PDF, or fails as told. A held printer waits inside
    /// `print` until released.
    #[derive(Default)]
    struct FakePrinter {
        fail: Option<fn() -> PdfError>,
        hold: bool,
        entered: Notify,
        release: Notify,
        printed: Mutex<Vec<PathBuf>>,
        fallbacks: AtomicUsize,
    }

    impl FakePrinter {
        fn ok() -> Self {
            Self::default()
        }
        fn failing(fail: fn() -> PdfError) -> Self {
            Self {
                fail: Some(fail),
                ..Self::default()
            }
        }
        fn held() -> Self {
            Self {
                hold: true,
                ..Self::default()
            }
        }
        fn printed(&self) -> Vec<PathBuf> {
            self.printed.lock().unwrap().clone()
        }
        fn fallbacks(&self) -> usize {
            self.fallbacks.load(Ordering::SeqCst)
        }
    }

    impl PdfPrinter for FakePrinter {
        fn print(
            &self,
            _job: PrintJob,
            path: PathBuf,
        ) -> Pin<Box<dyn Future<Output = Result<(), PdfError>> + Send + '_>> {
            Box::pin(async move {
                if self.hold {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
                self.printed.lock().unwrap().push(path.clone());
                match self.fail {
                    Some(fail) => Err(fail()),
                    None => {
                        std::fs::write(&path, b"%PDF-1.7").unwrap();
                        Ok(())
                    }
                }
            })
        }

        fn fallback(&self, _job: PrintJob) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async move {
                self.fallbacks.fetch_add(1, Ordering::SeqCst);
            })
        }
    }

    fn job() -> PrintJob {
        PrintJob::Inventory {
            list: DeviceList {
                network_id: "a".into(),
                devices: Vec::new(),
                last_scan: None,
                events: Vec::new(),
                online: 0,
                new_count: 0,
            },
            generated_ms: 1,
        }
    }

    const PDF_NAME: &str = "NetScope inventory 2026-12-22.pdf";

    #[tokio::test]
    async fn cancelled_save_does_nothing() {
        let (_dir, state) = state();
        let dialog = FakeDialog::answering(None);
        let printer = FakePrinter::ok();
        let r = export_pdf_impl(&state, dialog.clone(), &printer, job(), PDF_NAME).await;
        assert_eq!(r, Ok(ExportOutcome::Cancelled));
        assert_eq!(dialog.asked(), vec![(PDF_NAME.into(), "pdf".into())]);
        assert!(printer.printed().is_empty());
        assert_eq!(printer.fallbacks(), 0);
        assert!(state.reports.try_begin().is_some(), "the lock is released");
    }

    #[tokio::test]
    async fn saved_pdf_goes_to_the_picked_path() {
        let (dir, state) = state();
        let path = dir.path().join("report.pdf");
        let printer = FakePrinter::ok();
        let r = export_pdf_impl(
            &state,
            FakeDialog::answering(Some(path.clone())),
            &printer,
            job(),
            PDF_NAME,
        )
        .await;
        assert_eq!(r, Ok(ExportOutcome::Saved));
        assert_eq!(printer.printed(), vec![path.clone()]);
        assert_eq!(std::fs::read(&path).unwrap(), b"%PDF-1.7");
        assert_eq!(printer.fallbacks(), 0);
        assert!(state.reports.try_begin().is_some(), "the lock is released");
    }

    #[tokio::test]
    async fn print_failure_falls_back_to_the_print_dialog() {
        let (dir, state) = state();
        let path = dir.path().join("report.pdf");
        let printer = FakePrinter::failing(|| PdfError::Failed("E_FAIL".into()));
        let r = export_pdf_impl(
            &state,
            FakeDialog::answering(Some(path.clone())),
            &printer,
            job(),
            PDF_NAME,
        )
        .await;
        assert_eq!(r, Ok(ExportOutcome::PrintDialog));
        assert_eq!(printer.printed(), vec![path.clone()]);
        assert_eq!(printer.fallbacks(), 1);
        assert!(!path.exists(), "the empty probe file is removed");
        assert!(state.reports.try_begin().is_some(), "the lock is released");
    }

    #[tokio::test]
    async fn print_ready_timeout_falls_back_and_releases_the_lock() {
        let (dir, state) = state();
        let path = dir.path().join("report.pdf");
        let timed_out = FakePrinter::failing(|| PdfError::TimedOut);
        let r = export_pdf_impl(
            &state,
            FakeDialog::answering(Some(path.clone())),
            &timed_out,
            job(),
            PDF_NAME,
        )
        .await;
        assert_eq!(r, Ok(ExportOutcome::PrintDialog));
        assert_eq!(timed_out.fallbacks(), 1);

        let printer = FakePrinter::ok();
        let r = export_pdf_impl(
            &state,
            FakeDialog::answering(Some(path.clone())),
            &printer,
            job(),
            PDF_NAME,
        )
        .await;
        assert_eq!(r, Ok(ExportOutcome::Saved));
        assert_eq!(printer.printed(), vec![path]);
    }

    #[tokio::test]
    async fn a_second_export_while_one_runs_is_refused() {
        let (dir, state) = state();
        let first_printer = FakePrinter::held();
        let first = export_pdf_impl(
            &state,
            FakeDialog::answering(Some(dir.path().join("a.pdf"))),
            &first_printer,
            job(),
            PDF_NAME,
        );
        let second_dialog = FakeDialog::answering(Some(dir.path().join("b.pdf")));
        let second_printer = FakePrinter::ok();
        let others = async {
            first_printer.entered.notified().await;
            let pdf = export_pdf_impl(
                &state,
                second_dialog.clone(),
                &second_printer,
                job(),
                PDF_NAME,
            )
            .await;
            let csv = export_csv_impl(&state, second_dialog.clone(), 0).await;
            first_printer.release.notify_one();
            (pdf, csv)
        };
        let (first, (pdf, csv)) = tokio::join!(first, others);
        assert_eq!(first, Ok(ExportOutcome::Saved));
        assert_eq!(pdf, Err(EXPORT_RUNNING.to_string()));
        assert_eq!(csv, Err(EXPORT_RUNNING.to_string()));
        assert_eq!(EXPORT_RUNNING, "An export is already running.");
        assert!(second_dialog.asked().is_empty(), "no dialog for a refusal");
        assert!(second_printer.printed().is_empty());
    }

    #[tokio::test]
    async fn an_unwritable_path_is_an_error_and_skips_the_fallback() {
        let (dir, state) = state();
        let path = dir.path().join("no such folder").join("report.pdf");
        let printer = FakePrinter::ok();
        let r = export_pdf_impl(
            &state,
            FakeDialog::answering(Some(path)),
            &printer,
            job(),
            PDF_NAME,
        )
        .await;
        let e = r.unwrap_err();
        assert!(e.starts_with("Couldn't save the PDF: "), "{e}");
        assert!(!e.contains("no such folder"), "no path in the message: {e}");
        assert!(printer.printed().is_empty());
        assert_eq!(printer.fallbacks(), 0);
        assert!(state.reports.try_begin().is_some(), "the lock is released");
    }

    #[tokio::test]
    async fn csv_export_writes_the_inventory_file() {
        let (dir, state) = state();
        state.set_current_network(Some("a".into()));
        state.set_network_status(status("a", Profile::Home));
        let lan = Arc::new(FakeLan::default().answer(ip(1), GW).answer(ip(20), mac(20)));
        state.devices.set_deps(Arc::new(move || ScanDeps {
            lan: lan.clone(),
            names: Arc::new(FakeNames::default()),
            ports: Arc::new(FakePorts::default()),
            iface: Arc::new(HomeIface),
        }));
        crate::devices::scan_devices_impl(&state, SweepScope::Capped)
            .await
            .unwrap();
        let devices = get_inventory_impl(&state).await.unwrap().devices;
        assert_eq!(devices.len(), 2);

        let path = dir.path().join("inventory.csv");
        let dialog = FakeDialog::answering(Some(path.clone()));
        // Out of range: clamped to +14:00.
        let r = export_csv_impl(&state, dialog.clone(), 5000).await;
        assert_eq!(r, Ok(ExportOutcome::Saved));
        let today = chrono::Local::now().format("%Y-%m-%d");
        assert_eq!(
            dialog.asked(),
            vec![(format!("NetScope inventory {today}.csv"), "csv".into())]
        );
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written, inventory_csv(&devices, MAX_TZ_OFFSET_MIN));
        assert!(written.starts_with('\u{feff}'));
        assert_eq!(written.lines().count(), 3, "a header and two devices");
        assert!(state.reports.try_begin().is_some(), "the lock is released");
    }

    #[tokio::test]
    async fn csv_export_is_refused_off_home_networks_before_asking() {
        let (_dir, state) = state();
        state.set_current_network(Some("a".into()));
        state.set_network_status(status("a", Profile::NotMine));
        let dialog = FakeDialog::answering(None);
        let r = export_csv_impl(&state, dialog.clone(), 0).await;
        assert_eq!(r, Err(INVENTORY_NOT_HOME.to_string()));
        assert!(dialog.asked().is_empty());
        assert!(state.reports.try_begin().is_some(), "the lock is released");
    }

    #[tokio::test]
    async fn print_job_is_handed_over_once() {
        let (_dir, state) = state();
        assert!(get_print_job_impl(&state).is_none());
        state.reports.set_job(job());
        assert!(matches!(
            get_print_job_impl(&state),
            Some(PrintJob::Inventory {
                generated_ms: 1,
                ..
            })
        ));
        assert!(get_print_job_impl(&state).is_none());
    }

    #[tokio::test]
    async fn print_ready_signals_once_and_a_late_call_does_nothing() {
        let (_dir, state) = state();
        print_ready_impl(&state); // nothing waiting yet
        let ready = state.reports.expect_ready();
        print_ready_impl(&state);
        tokio::time::timeout(std::time::Duration::from_secs(1), ready)
            .await
            .expect("ready was signalled in time")
            .expect("ready was signalled");
        print_ready_impl(&state); // late duplicate
                                  // A new wait is not satisfied by the earlier calls.
        let mut next = state.reports.expect_ready();
        assert!(next.try_recv().is_err());
    }
}
