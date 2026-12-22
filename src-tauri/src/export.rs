//! Exporting the ISP report and the device inventory: as a PDF through the
//! print window, or the inventory as CSV. The path always comes from the
//! native Save dialog, never from the UI.
//!
//! Logs carry counts, durations and error kinds only, never the provider name,
//! device names or file paths.

use std::fs::OpenOptions;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use specta::Type;
use tauri::AppHandle;
use tokio::sync::oneshot;

use netscope_core::monitor::system_clock;
use netscope_core::net::iface::network_label;
use netscope_core::report::{inventory_csv, IspReport, ReportRequest};
use netscope_core::store::DeviceList;

use crate::commands::clamp_tz;
use crate::pdf::PdfError;
use crate::print_window::{NativeDialog, WindowPrinter};
use crate::reports::{get_inventory_impl, get_isp_report_impl};
use crate::state::{lock, AppState};

pub const EXPORT_RUNNING: &str = "An export is already running.";
pub const COULDNT_OPEN_PRINT_DIALOG: &str = "Couldn't open the print dialog.";
pub const COULDNT_PREPARE_REPORT: &str = "Couldn't prepare the report for printing.";
const COULDNT_SAVE_PDF: &str = "Couldn't save the PDF:";
const COULDNT_SAVE_CSV: &str = "Couldn't save the CSV:";
const ISP_REPORT_NAME: &str = "NetScope ISP report";
const INVENTORY_NAME: &str = "NetScope inventory";
/// Temporary names tried after the first is taken.
const TEMP_TRIES: u32 = 16;
/// Moves into place tried again after the first is refused, and how long
/// apart.
const RENAME_TRIES: u32 = 5;
const RENAME_RETRY: Duration = Duration::from_millis(100);

/// What the print window renders. Only ever sent to the UI.
#[derive(Serialize, Type, Clone)]
pub enum PrintJob {
    Isp(IspReport),
    /// `label`: the network's name as the Overview shows it.
    Inventory {
        list: DeviceList,
        label: String,
        generated_ms: i64,
    },
}

/// `PrintDialog`: saving directly failed and the print window is showing the
/// system print dialog instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
pub enum ExportOutcome {
    Saved,
    Cancelled,
    PrintDialog,
}

/// What to export as a PDF.
pub enum PdfSource {
    Isp(ReportRequest),
    Inventory,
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
    /// Shows the job in the system print dialog. `Err` (a reason fit for the
    /// log) when the dialog could not be shown.
    fn fallback(
        &self,
        job: PrintJob,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>>;
}

/// Exports: one at a time, and the hand-over to the print window.
#[derive(Default)]
pub struct ReportsState {
    busy: tokio::sync::Mutex<()>,
    /// What the print window renders; it takes it once.
    job: Mutex<Option<PrintJob>>,
    /// Fired by the print window once it has rendered: `true`, or `false`
    /// when it had no job to render.
    ready: Mutex<Option<oneshot::Sender<bool>>>,
}

impl ReportsState {
    /// The one-export lock. It is released when the guard drops, on every path.
    pub fn try_begin(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        self.busy.try_lock().map_err(|_| EXPORT_RUNNING.to_string())
    }

    pub fn set_job(&self, job: PrintJob) {
        *lock(&self.job) = Some(job);
    }

    pub fn take_job(&self) -> Option<PrintJob> {
        lock(&self.job).take()
    }

    /// Arms the ready signal; a signal armed earlier is dropped.
    pub fn expect_ready(&self) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        *lock(&self.ready) = Some(tx);
        rx
    }

    /// The print window has rendered (`ok`), or found nothing to render. A
    /// late or repeated call does nothing.
    pub fn ready(&self, ok: bool) {
        if let Some(tx) = lock(&self.ready).take() {
            // The waiter may have timed out and gone.
            let _ = tx.send(ok);
        }
    }
}

/// Saves the ISP report or the inventory as a PDF where the user picks. One
/// export at a time; the data is read under the lock, through the same
/// clamps and gates as the Reports screen.
pub async fn export_pdf_impl(
    state: &AppState,
    dialog: Arc<dyn SaveDialog>,
    printer: &dyn PdfPrinter,
    source: PdfSource,
) -> Result<ExportOutcome, String> {
    let _busy = state.reports.try_begin()?;
    let (job, stem) = match source {
        PdfSource::Isp(req) => (
            PrintJob::Isp(get_isp_report_impl(state, req).await?),
            ISP_REPORT_NAME,
        ),
        PdfSource::Inventory => (inventory_job(state).await?, INVENTORY_NAME),
    };
    let Some(path) = pick(dialog, &default_name(stem, "pdf"), "pdf").await else {
        return Ok(ExportOutcome::Cancelled);
    };
    // PrintToPdf writes a temporary file beside the picked one, renamed over
    // it only once complete: a file already there is never opened for
    // writing, so a failed print can't leave it half-written. Creating the
    // temporary file checks the folder can be written: if not, that is the
    // user's to fix and the print dialog wouldn't help.
    let target = path.clone();
    let tmp = blocking(move || temp_beside(&target))
        .await
        .map_err(|e| save_failed("path not writable", &e))?;
    let started = Instant::now();
    let printed = printer.print(job.clone(), tmp.clone()).await;
    let Err(e) = printed else {
        let from = tmp.clone();
        return match blocking(move || replace(&from, &path)).await {
            Ok(()) => {
                tracing::info!(elapsed = ?started.elapsed(), "pdf export saved");
                Ok(ExportOutcome::Saved)
            }
            Err(e) => {
                remove_temp(tmp).await;
                Err(save_failed("pdf not moved into place", &e))
            }
        };
    };
    if matches!(e, PdfError::TimedOut) {
        // WebView2 may still be writing it: leave it alone.
        tracing::warn!("pdf export: temporary file left behind after the timeout");
    } else {
        remove_temp(tmp).await;
    }
    // A page with no report would print just as empty in the dialog.
    if matches!(e, PdfError::NothingToPrint) {
        tracing::warn!(error = %e, elapsed = ?started.elapsed(), "pdf export failed");
        return Err(COULDNT_PREPARE_REPORT.to_string());
    }
    tracing::warn!(error = %e, elapsed = ?started.elapsed(), "pdf export failed; trying the print dialog");
    match printer.fallback(job).await {
        Ok(()) => Ok(ExportOutcome::PrintDialog),
        Err(why) => {
            tracing::warn!(error = %why, "print dialog not shown");
            Err(COULDNT_OPEN_PRINT_DIALOG.to_string())
        }
    }
}

/// Saves the inventory as CSV where the user picks. One export at a time.
pub async fn export_csv_impl(
    state: &AppState,
    dialog: Arc<dyn SaveDialog>,
    tz_offset_min: i32,
) -> Result<ExportOutcome, String> {
    let _busy = state.reports.try_begin()?;
    let tz_offset_min = clamp_tz(tz_offset_min);
    // The Home gate, before asking where to save.
    let list = get_inventory_impl(state).await?;
    let Some(path) = pick(dialog, &default_name(INVENTORY_NAME, "csv"), "csv").await else {
        return Ok(ExportOutcome::Cancelled);
    };
    let csv = inventory_csv(&list.devices, tz_offset_min);
    blocking(move || std::fs::write(&path, csv))
        .await
        .map_err(|e| {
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

/// The print window has rendered its job (`ok`), or had none to render.
pub fn print_ready_impl(state: &AppState, ok: bool) {
    state.reports.ready(ok);
}

/// The inventory (Home gate) with the network's label, as the Overview names it.
async fn inventory_job(state: &AppState) -> Result<PrintJob, String> {
    let list = get_inventory_impl(state).await?;
    let label = match state.reads.network(&list.network_id).await {
        Some((label, _)) => label,
        None => network_label(None, &list.network_id),
    };
    Ok(PrintJob::Inventory {
        list,
        label,
        generated_ms: system_clock()(),
    })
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
            // The dialog task panicked (the plugin unwraps its channel): no
            // path was picked, so nothing is written; treat it as a cancel.
            tracing::warn!(error = %e, "save dialog task failed");
            None
        })
}

/// Runs file I/O on a blocking thread; a task that panicked is an error.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(io::Error::other(e)))
}

/// "Couldn't save the PDF: {reason}", logged with the error kind only.
fn save_failed(what: &str, e: &io::Error) -> String {
    tracing::warn!(kind = ?e.kind(), "pdf export: {what}");
    format!("{COULDNT_SAVE_PDF} {e}")
}

/// Creates an empty, new temporary file beside `target` for PrintToPdf to
/// write: `.{name}.netscope-tmp-{pid}-{n}.pdf`. `target` itself is only
/// looked at: a read-only one could never be replaced, so it fails here,
/// before printing.
fn temp_beside(target: &Path) -> io::Result<PathBuf> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    if std::fs::metadata(target).is_ok_and(|m| m.permissions().readonly()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let name = name.to_string_lossy();
    let pid = std::process::id();
    let mut tries = 0;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".{name}.netscope-tmp-{pid}-{n}.pdf"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(_) => return Ok(tmp),
            // One left behind by an earlier timeout: take the next number.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < TEMP_TRIES => {
                tries += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Moves the finished PDF over `target` (replacing a file already there).
/// A scanner may still hold the fresh file for a moment, so a refused move
/// is tried again briefly.
fn replace(tmp: &Path, target: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(tmp, target) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries < RENAME_TRIES => {
                tries += 1;
                std::thread::sleep(RENAME_RETRY);
            }
            done => return done,
        }
    }
}

/// Takes away a temporary file the export no longer needs.
async fn remove_temp(tmp: PathBuf) {
    if let Err(e) = blocking(move || std::fs::remove_file(&tmp)).await {
        tracing::warn!(kind = ?e.kind(), "pdf export: temporary file not removed");
    }
}

async fn export_pdf(
    app: AppHandle,
    state: &AppState,
    source: PdfSource,
) -> Result<ExportOutcome, String> {
    export_pdf_impl(
        state,
        Arc::new(NativeDialog::new(app.clone())),
        &WindowPrinter::new(app),
        source,
    )
    .await
}

#[tauri::command]
pub async fn export_isp_pdf(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    req: ReportRequest,
) -> Result<ExportOutcome, String> {
    export_pdf(app, &state, PdfSource::Isp(req)).await
}

#[tauri::command]
pub async fn export_inventory_pdf(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<ExportOutcome, String> {
    export_pdf(app, &state, PdfSource::Inventory).await
}

#[tauri::command]
pub async fn export_inventory_csv(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    tz_offset_min: i32,
) -> Result<ExportOutcome, String> {
    export_csv_impl(&state, Arc::new(NativeDialog::new(app)), tz_offset_min).await
}

#[tauri::command]
pub fn get_print_job(state: tauri::State<'_, AppState>) -> Option<PrintJob> {
    get_print_job_impl(&state)
}

/// `ok`: `false` when the page had no job to render; the export then ends
/// with an error rather than saving an empty page.
#[tauri::command]
pub fn print_ready(state: tauri::State<'_, AppState>, ok: bool) {
    print_ready_impl(&state, ok);
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use netscope_core::discover::fake::{ip, mac, FakeLan, FakeNames, FakePorts, GW};
    use netscope_core::discover::scan::ScanDeps;
    use netscope_core::discover::SweepScope;
    use netscope_core::model::Profile;
    use netscope_core::report::ReportPeriod;
    use netscope_core::store::{open_store, ReadPool, WriteBatch};
    use tokio::sync::Notify;

    use super::*;
    use crate::commands::MAX_TZ_OFFSET_MIN;
    use crate::events::NetworkChanged;
    use crate::reports::INVENTORY_NOT_HOME;
    use crate::test_support::HomeIface;

    const NET: &str = "a";
    const LABEL: &str = "Home Wi-Fi";

    /// A state whose current network `a` ("Home Wi-Fi") is marked Home.
    fn home_state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("netscope.db");
        let (writer, _) = open_store(&path, 0).unwrap();
        let state = AppState::new(ReadPool::open(&path).unwrap(), Arc::new(writer));
        state.writer.send(WriteBatch {
            samples: Vec::new(),
            state: None,
            incidents: Vec::new(),
            network_seen: Some((NET.into(), LABEL.into(), system_clock()())),
        });
        state.writer.flush();
        state.set_current_network(Some(NET.into()));
        state.set_network_status(status(Profile::Home));
        (dir, state)
    }

    fn status(profile: Profile) -> NetworkChanged {
        NetworkChanged {
            network_id: Some(NET.into()),
            label: LABEL.into(),
            profile,
            vpn: false,
            identity_fallback: false,
        }
    }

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

    /// Writes a stand-in PDF, or fails as told (a `partial` one after
    /// writing half a file, as PrintToPdf may). A held printer waits inside
    /// `print` until released.
    #[derive(Default)]
    struct FakePrinter {
        fail: Option<fn() -> PdfError>,
        partial: bool,
        fallback_fails: bool,
        hold: bool,
        entered: Notify,
        release: Notify,
        printed: Mutex<Vec<PathBuf>>,
        jobs: Mutex<Vec<PrintJob>>,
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
        /// Fails after writing part of a file where it was told to.
        fn failing_partway(fail: fn() -> PdfError) -> Self {
            Self {
                partial: true,
                ..Self::failing(fail)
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
            job: PrintJob,
            path: PathBuf,
        ) -> Pin<Box<dyn Future<Output = Result<(), PdfError>> + Send + '_>> {
            Box::pin(async move {
                if self.hold {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
                self.printed.lock().unwrap().push(path.clone());
                self.jobs.lock().unwrap().push(job);
                match self.fail {
                    Some(fail) => {
                        if self.partial {
                            std::fs::write(&path, b"%PDF-1.7 half").unwrap();
                        }
                        Err(fail())
                    }
                    None => {
                        std::fs::write(&path, b"%PDF-1.7").unwrap();
                        Ok(())
                    }
                }
            })
        }

        fn fallback(
            &self,
            _job: PrintJob,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            Box::pin(async move {
                self.fallbacks.fetch_add(1, Ordering::SeqCst);
                if self.fallback_fails {
                    Err("window gone".to_string())
                } else {
                    Ok(())
                }
            })
        }
    }

    fn assert_lock_released(state: &AppState) {
        assert!(state.reports.try_begin().is_ok(), "the lock is released");
    }

    /// The temporary files an export left in `dir`.
    fn temp_files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(".netscope-tmp-"))
            .collect()
    }

    /// The one path the printer was given: a temporary file beside `target`.
    fn printed_temp(printer: &FakePrinter, target: &Path) -> PathBuf {
        let printed = printer.printed();
        assert_eq!(printed.len(), 1);
        let tmp = printed[0].clone();
        assert_ne!(tmp, target, "never printed straight to the picked file");
        assert_eq!(tmp.parent(), target.parent(), "in the same folder");
        let name = tmp.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(".report.pdf.netscope-tmp-"), "{name}");
        assert!(name.ends_with(".pdf"), "{name}");
        tmp
    }

    fn job() -> PrintJob {
        PrintJob::Inventory {
            list: DeviceList {
                network_id: NET.into(),
                devices: Vec::new(),
                last_scan: None,
                events: Vec::new(),
                online: 0,
                new_count: 0,
            },
            label: LABEL.into(),
            generated_ms: 1,
        }
    }

    async fn export_inventory(
        state: &AppState,
        dialog: Arc<FakeDialog>,
        printer: &FakePrinter,
    ) -> Result<ExportOutcome, String> {
        export_pdf_impl(state, dialog, printer, PdfSource::Inventory).await
    }

    #[tokio::test]
    async fn cancelled_save_does_nothing() {
        let (_dir, state) = home_state();
        let dialog = FakeDialog::answering(None);
        let printer = FakePrinter::ok();
        let r = export_inventory(&state, dialog.clone(), &printer).await;
        assert_eq!(r, Ok(ExportOutcome::Cancelled));
        assert_eq!(dialog.asked().len(), 1);
        assert!(printer.printed().is_empty());
        assert_eq!(printer.fallbacks(), 0);
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn pdf_default_names_carry_todays_date() {
        let (_dir, state) = home_state();
        let printer = FakePrinter::ok();
        let dialog = FakeDialog::answering(None);
        let req = ReportRequest {
            period: ReportPeriod::Days7,
            tz_offset_min: 0,
        };
        let r = export_pdf_impl(&state, dialog.clone(), &printer, PdfSource::Isp(req)).await;
        assert_eq!(r, Ok(ExportOutcome::Cancelled));
        export_inventory(&state, dialog.clone(), &printer)
            .await
            .unwrap();
        assert_eq!(
            dialog.asked(),
            vec![
                (default_name(ISP_REPORT_NAME, "pdf"), "pdf".into()),
                (default_name(INVENTORY_NAME, "pdf"), "pdf".into()),
            ]
        );
        let today = chrono::Local::now().format("%Y-%m-%d");
        assert_eq!(
            default_name(ISP_REPORT_NAME, "pdf"),
            format!("NetScope ISP report {today}.pdf")
        );
        assert_eq!(
            default_name(INVENTORY_NAME, "pdf"),
            format!("NetScope inventory {today}.pdf")
        );
    }

    #[tokio::test]
    async fn saved_pdf_goes_to_the_picked_path() {
        let (dir, state) = home_state();
        let path = dir.path().join("report.pdf");
        let printer = FakePrinter::ok();
        let r = export_inventory(&state, FakeDialog::answering(Some(path.clone())), &printer).await;
        assert_eq!(r, Ok(ExportOutcome::Saved));
        printed_temp(&printer, &path);
        assert_eq!(std::fs::read(&path).unwrap(), b"%PDF-1.7");
        assert!(temp_files(dir.path()).is_empty(), "renamed into place");
        assert_eq!(printer.fallbacks(), 0);
        // The inventory job carries the network's label.
        assert!(matches!(
            printer.jobs.lock().unwrap().as_slice(),
            [PrintJob::Inventory { label, .. }] if label == LABEL
        ));
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn print_failure_falls_back_to_the_print_dialog() {
        let (dir, state) = home_state();
        let path = dir.path().join("report.pdf");
        let printer = FakePrinter::failing(|| PdfError::Failed("E_FAIL".into()));
        let r = export_inventory(&state, FakeDialog::answering(Some(path.clone())), &printer).await;
        assert_eq!(r, Ok(ExportOutcome::PrintDialog));
        printed_temp(&printer, &path);
        assert_eq!(printer.fallbacks(), 1);
        assert!(!path.exists());
        assert!(
            temp_files(dir.path()).is_empty(),
            "the temporary file is removed"
        );
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn a_failed_print_leaves_an_existing_file_alone() {
        let (dir, state) = home_state();
        let path = dir.path().join("report.pdf");
        std::fs::write(&path, b"last week's report").unwrap();
        let printer = FakePrinter::failing_partway(|| PdfError::Failed("E_FAIL".into()));
        let r = export_inventory(&state, FakeDialog::answering(Some(path.clone())), &printer).await;
        assert_eq!(r, Ok(ExportOutcome::PrintDialog));
        assert_eq!(std::fs::read(&path).unwrap(), b"last week's report");
        assert!(temp_files(dir.path()).is_empty());
    }

    #[tokio::test]
    async fn a_saved_pdf_replaces_an_existing_file() {
        let (dir, state) = home_state();
        let path = dir.path().join("report.pdf");
        std::fs::write(&path, b"last week's report").unwrap();
        let printer = FakePrinter::ok();
        let r = export_inventory(&state, FakeDialog::answering(Some(path.clone())), &printer).await;
        assert_eq!(r, Ok(ExportOutcome::Saved));
        assert_eq!(std::fs::read(&path).unwrap(), b"%PDF-1.7");
        assert!(temp_files(dir.path()).is_empty());
    }

    #[tokio::test]
    async fn a_pdf_that_cannot_be_moved_into_place_is_an_error() {
        let (dir, state) = home_state();
        // A folder by that name: the finished PDF can't replace it.
        let path = dir.path().join("report.pdf");
        std::fs::create_dir(&path).unwrap();
        let printer = FakePrinter::ok();
        let r = export_inventory(&state, FakeDialog::answering(Some(path.clone())), &printer).await;
        let e = r.unwrap_err();
        assert!(e.starts_with("Couldn't save the PDF: "), "{e}");
        assert!(!e.contains("report.pdf"), "no path in the message: {e}");
        assert_eq!(printer.fallbacks(), 0);
        assert!(path.is_dir());
        assert!(temp_files(dir.path()).is_empty());
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn a_read_only_file_is_an_error_before_printing() {
        let (dir, state) = home_state();
        let path = dir.path().join("report.pdf");
        std::fs::write(&path, b"last week's report").unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms.clone()).unwrap();
        let printer = FakePrinter::ok();
        let r = export_inventory(&state, FakeDialog::answering(Some(path.clone())), &printer).await;
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(&path, perms).unwrap();
        let e = r.unwrap_err();
        assert!(e.starts_with("Couldn't save the PDF: "), "{e}");
        assert!(printer.printed().is_empty());
        assert_eq!(printer.fallbacks(), 0);
        assert_eq!(std::fs::read(&path).unwrap(), b"last week's report");
        assert!(temp_files(dir.path()).is_empty());
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn a_print_dialog_that_cannot_be_shown_is_an_error() {
        let (dir, state) = home_state();
        let printer = FakePrinter {
            fail: Some(|| PdfError::TimedOut),
            fallback_fails: true,
            ..FakePrinter::default()
        };
        let r = export_inventory(
            &state,
            FakeDialog::answering(Some(dir.path().join("report.pdf"))),
            &printer,
        )
        .await;
        assert_eq!(r, Err(COULDNT_OPEN_PRINT_DIALOG.to_string()));
        assert_eq!(COULDNT_OPEN_PRINT_DIALOG, "Couldn't open the print dialog.");
        assert_eq!(printer.fallbacks(), 1);
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn a_print_to_pdf_timeout_leaves_the_file_alone_and_falls_back() {
        let (dir, state) = home_state();
        let path = dir.path().join("report.pdf");
        std::fs::write(&path, b"last week's report").unwrap();
        let printer = FakePrinter::failing_partway(|| PdfError::TimedOut);
        let r = export_inventory(&state, FakeDialog::answering(Some(path.clone())), &printer).await;
        assert_eq!(r, Ok(ExportOutcome::PrintDialog));
        assert_eq!(printer.fallbacks(), 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"last week's report");
        let tmp = printed_temp(&printer, &path);
        assert!(tmp.exists(), "WebView2 may still be writing it");
        assert_eq!(temp_files(dir.path()), vec![tmp]);
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn print_ready_timeout_falls_back_and_releases_the_lock() {
        let (dir, state) = home_state();
        let path = dir.path().join("report.pdf");
        let timed_out = FakePrinter::failing(|| PdfError::NotReady);
        let r = export_inventory(
            &state,
            FakeDialog::answering(Some(path.clone())),
            &timed_out,
        )
        .await;
        assert_eq!(r, Ok(ExportOutcome::PrintDialog));
        assert_eq!(timed_out.fallbacks(), 1);

        let printer = FakePrinter::ok();
        let r = export_inventory(&state, FakeDialog::answering(Some(path.clone())), &printer).await;
        assert_eq!(r, Ok(ExportOutcome::Saved));
        printed_temp(&printer, &path);
    }

    #[tokio::test]
    async fn a_second_export_while_one_runs_is_refused() {
        let (dir, state) = home_state();
        let first_printer = FakePrinter::held();
        let first = export_inventory(
            &state,
            FakeDialog::answering(Some(dir.path().join("a.pdf"))),
            &first_printer,
        );
        let second_dialog = FakeDialog::answering(Some(dir.path().join("b.pdf")));
        let second_printer = FakePrinter::ok();
        let others = async {
            first_printer.entered.notified().await;
            let pdf = export_inventory(&state, second_dialog.clone(), &second_printer).await;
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
        let (dir, state) = home_state();
        let path = dir.path().join("no such folder").join("report.pdf");
        let printer = FakePrinter::ok();
        let r = export_inventory(&state, FakeDialog::answering(Some(path)), &printer).await;
        let e = r.unwrap_err();
        assert!(e.starts_with("Couldn't save the PDF: "), "{e}");
        assert!(!e.contains("no such folder"), "no path in the message: {e}");
        assert!(printer.printed().is_empty());
        assert_eq!(printer.fallbacks(), 0);
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn a_pdf_export_off_home_networks_is_refused_before_asking() {
        let (_dir, state) = home_state();
        state.set_network_status(status(Profile::NotMine));
        let dialog = FakeDialog::answering(None);
        let r = export_inventory(&state, dialog.clone(), &FakePrinter::ok()).await;
        assert_eq!(r, Err(INVENTORY_NOT_HOME.to_string()));
        assert!(dialog.asked().is_empty());
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn csv_export_writes_the_inventory_file() {
        let (dir, state) = home_state();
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
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn csv_export_is_refused_off_home_networks_before_asking() {
        let (_dir, state) = home_state();
        state.set_network_status(status(Profile::NotMine));
        let dialog = FakeDialog::answering(None);
        let r = export_csv_impl(&state, dialog.clone(), 0).await;
        assert_eq!(r, Err(INVENTORY_NOT_HOME.to_string()));
        assert!(dialog.asked().is_empty());
        assert_lock_released(&state);
    }

    #[tokio::test]
    async fn print_job_is_handed_over_once() {
        let (_dir, state) = home_state();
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
        let (_dir, state) = home_state();
        // Nothing is waiting yet.
        print_ready_impl(&state, true);
        let ready = state.reports.expect_ready();
        print_ready_impl(&state, true);
        let ok = tokio::time::timeout(Duration::from_secs(1), ready)
            .await
            .expect("ready was signalled in time")
            .expect("ready was signalled");
        assert!(ok);
        // A late duplicate.
        print_ready_impl(&state, false);
    }

    #[tokio::test]
    async fn a_page_with_nothing_to_print_says_so() {
        let (_dir, state) = home_state();
        let ready = state.reports.expect_ready();
        print_ready_impl(&state, false);
        let ok = tokio::time::timeout(Duration::from_secs(1), ready)
            .await
            .expect("signalled in time")
            .expect("signalled");
        assert!(!ok);
    }

    #[tokio::test]
    async fn nothing_to_print_is_an_error_and_skips_the_fallback() {
        let (dir, state) = home_state();
        let path = dir.path().join("report.pdf");
        let printer = FakePrinter::failing(|| PdfError::NothingToPrint);
        let r = export_inventory(&state, FakeDialog::answering(Some(path.clone())), &printer).await;
        assert_eq!(r, Err(COULDNT_PREPARE_REPORT.to_string()));
        assert_eq!(
            COULDNT_PREPARE_REPORT,
            "Couldn't prepare the report for printing."
        );
        assert_eq!(printer.fallbacks(), 0);
        assert!(!path.exists(), "nothing is left at the picked path");
        assert!(temp_files(dir.path()).is_empty());
        assert_lock_released(&state);
    }
}
