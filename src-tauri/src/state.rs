//! Shared application state, managed by Tauri.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::{oneshot, watch};

use netscope_core::diagnose::live::{run_now, LiveConfig, LiveDeps, Progress};
use netscope_core::diagnose::Verdict;
use netscope_core::model::{MonitorHealth, Profile};
use netscope_core::monitor::{SupervisorHandle, SystemIface};
use netscope_core::net::isp::RouteTrace;
use netscope_core::net::link::WinLinkReader;
use netscope_core::probe::win::WinProber;
use netscope_core::store::{ReadPool, StoreWriter};

use crate::commands::COULDNT_RUN;
use crate::devices::{real_deps, DeviceService};
use crate::events::NetworkChanged;
use crate::reports::PrintJob;
use crate::single_flight::SingleFlight;
use crate::wifi::{real_wifi_deps, WifiService};

/// Locks `m`, carrying on with its data if a panic poisoned it.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs the blocking right-now test. The real one probes the network; tests
/// inject a fake so they never touch it.
pub trait LiveRunner: Send + Sync {
    fn run(
        &self,
        known_trace: Option<RouteTrace>,
        peak_throughput_7d: Option<f64>,
        on_progress: &(dyn Fn(Progress) + Sync),
    ) -> Result<(Verdict, Option<RouteTrace>), String>;
}

/// Probes with a fresh prober, link reader and interface reader per run.
pub struct RealLiveRunner;

impl LiveRunner for RealLiveRunner {
    fn run(
        &self,
        known_trace: Option<RouteTrace>,
        peak_throughput_7d: Option<f64>,
        on_progress: &(dyn Fn(Progress) + Sync),
    ) -> Result<(Verdict, Option<RouteTrace>), String> {
        let prober = WinProber::new().map_err(|e| format!("cannot start probing: {e}"))?;
        let deps = LiveDeps {
            prober: Arc::new(prober),
            link: Arc::new(WinLinkReader::new()),
            iface: Arc::new(SystemIface),
            known_trace,
        };
        // The monitor's anchors and thresholds. Live and stored verdicts share
        // `Thresholds::default()` until Settings (M8) makes thresholds
        // configurable; the monitor's real config must be passed here then.
        Ok(run_now(
            &LiveConfig::default(),
            &deps,
            peak_throughput_7d,
            on_progress,
        ))
    }
}

/// The right-now test in flight, keyed by its network: late callers for the
/// same network join it instead of starting another.
pub type DiagnosisSlot = SingleFlight<String>;

/// Exports: one at a time, and the hand-over to the print window.
#[derive(Default)]
pub struct ReportsState {
    busy: tokio::sync::Mutex<()>,
    /// What the print window renders; it takes it once.
    job: Mutex<Option<PrintJob>>,
    /// Fired by the print window once it has rendered.
    ready: Mutex<Option<oneshot::Sender<()>>>,
}

impl ReportsState {
    /// The one-export lock, or `None` while another export holds it. The
    /// lock is released when the guard drops, on every path.
    pub fn try_begin(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        self.busy.try_lock().ok()
    }

    pub fn set_job(&self, job: PrintJob) {
        *lock(&self.job) = Some(job);
    }

    pub fn take_job(&self) -> Option<PrintJob> {
        lock(&self.job).take()
    }

    /// Arms the ready signal; a signal armed earlier is dropped.
    pub fn expect_ready(&self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        *lock(&self.ready) = Some(tx);
        rx
    }

    /// The print window has rendered. A late or repeated call does nothing.
    pub fn ready(&self) {
        if let Some(tx) = lock(&self.ready).take() {
            // The waiter may have timed out and gone.
            let _ = tx.send(());
        }
    }
}

pub struct AppState {
    pub reads: ReadPool,
    pub writer: Arc<StoreWriter>,
    /// The network the monitor last reported; `get_overview` reads this.
    /// Shared so a right-now test can check it is still current when it ends.
    pub current_network: Arc<Mutex<Option<String>>>,
    /// The last `network-changed` payload, for `get_status`. Shared so a
    /// device scan can re-check its gate (profile, VPN) while it runs.
    network_status: Arc<Mutex<Option<NetworkChanged>>>,
    /// The supervisor's health channel, for `get_status`.
    monitor_health: Mutex<Option<watch::Receiver<MonitorHealth>>>,
    /// Where a corrupt database was moved at startup, for `get_status`.
    recovered_from: Mutex<Option<String>>,
    /// Runs the right-now test; replaced in tests.
    pub runner: Arc<dyn LiveRunner>,
    /// The right-now test in flight (one at a time).
    pub diagnosis_run: DiagnosisSlot,
    /// Device scans: the gate, the background sweep and the Join wake-up.
    pub devices: DeviceService,
    /// The Wi-Fi view and its single-flight scans.
    pub wifi: WifiService,
    /// PDF and CSV exports.
    pub reports: ReportsState,
    /// Taken on quit so the monitor can shut down cleanly.
    pub supervisor: tokio::sync::Mutex<Option<SupervisorHandle>>,
    /// Set by the first Quit; later Quits are ignored.
    quitting: AtomicBool,
    /// Debug builds only: the next probe call panics.
    #[cfg(debug_assertions)]
    pub panic_flag: Arc<std::sync::atomic::AtomicBool>,
}

impl AppState {
    pub fn new(reads: ReadPool, writer: Arc<StoreWriter>) -> Self {
        Self {
            reads,
            writer,
            current_network: Arc::default(),
            network_status: Arc::default(),
            monitor_health: Mutex::new(None),
            recovered_from: Mutex::new(None),
            runner: Arc::new(RealLiveRunner),
            diagnosis_run: SingleFlight::new(COULDNT_RUN, "right-now test task failed"),
            devices: DeviceService::new(real_deps()),
            wifi: WifiService::new(real_wifi_deps()),
            reports: ReportsState::default(),
            supervisor: tokio::sync::Mutex::new(None),
            quitting: AtomicBool::new(false),
            #[cfg(debug_assertions)]
            panic_flag: Arc::default(),
        }
    }

    pub fn current_network(&self) -> Option<String> {
        lock(&self.current_network).clone()
    }

    pub fn set_current_network(&self, id: Option<String>) {
        *lock(&self.current_network) = id;
    }

    pub fn network_status(&self) -> Option<NetworkChanged> {
        lock(&self.network_status).clone()
    }

    /// The cell behind `network_status`, for checks that outlive the call.
    pub fn network_status_cell(&self) -> Arc<Mutex<Option<NetworkChanged>>> {
        Arc::clone(&self.network_status)
    }

    pub fn set_network_status(&self, status: NetworkChanged) {
        *lock(&self.network_status) = Some(status);
    }

    /// Keeps the cached payload in step after the user sets a profile.
    pub fn update_network_profile(&self, network_id: &str, profile: Profile) {
        let mut guard = lock(&self.network_status);
        if let Some(n) = guard
            .as_mut()
            .filter(|n| n.network_id.as_deref() == Some(network_id))
        {
            n.profile = profile;
        }
    }

    pub fn recovered_from(&self) -> Option<String> {
        lock(&self.recovered_from).clone()
    }

    pub fn set_recovered_from(&self, moved_to: Option<String>) {
        *lock(&self.recovered_from) = moved_to;
    }

    pub fn set_monitor_health(&self, rx: watch::Receiver<MonitorHealth>) {
        *lock(&self.monitor_health) = Some(rx);
    }

    /// The monitor's current health; "starting" until the supervisor exists.
    pub fn monitor_health(&self) -> MonitorHealth {
        lock(&self.monitor_health).as_ref().map_or_else(
            || MonitorHealth::Paused {
                reason: "starting".to_string(),
            },
            |rx| rx.borrow().clone(),
        )
    }

    /// Runs the shutdown sequence once: stops the monitor (closing any open
    /// incident), bounded by `timeout`, then flushes the store. Returns
    /// `false` without doing anything if a quit is already under way, so the
    /// caller must not exit in that case.
    pub async fn shutdown_once(&self, timeout: Duration) -> bool {
        if self.quitting.swap(true, Ordering::SeqCst) {
            return false;
        }
        let handle = self.supervisor.lock().await.take();
        if let Some(handle) = handle {
            bounded(handle.shutdown(), timeout, "monitor shutdown").await;
        }
        let writer = Arc::clone(&self.writer);
        let flush = async move {
            if let Err(e) = tokio::task::spawn_blocking(move || writer.flush()).await {
                tracing::warn!(error = %e, "final store flush failed");
            }
        };
        bounded(flush, timeout, "final store flush").await;
        true
    }
}

/// Awaits `fut` for at most `timeout`; on timeout logs a warning and gives up.
async fn bounded<F: Future>(fut: F, timeout: Duration, what: &str) {
    if tokio::time::timeout(timeout, fut).await.is_err() {
        tracing::warn!(what, ?timeout, "timed out; continuing to exit");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = netscope_core::store::open_store(&path, 0).unwrap();
        let reads = ReadPool::open(&path).unwrap();
        (dir, AppState::new(reads, Arc::new(w)))
    }

    #[tokio::test]
    async fn second_quit_returns_false_and_does_not_exit() {
        let (_d, s) = state();
        assert!(s.shutdown_once(Duration::from_secs(1)).await);
        assert!(!s.shutdown_once(Duration::from_secs(1)).await);
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_gives_up_on_a_hung_future() {
        let t0 = tokio::time::Instant::now();
        bounded(
            std::future::pending::<()>(),
            Duration::from_secs(10),
            "test",
        )
        .await;
        assert_eq!(t0.elapsed(), Duration::from_secs(10));
    }
}
