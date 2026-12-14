//! Shared application state, managed by Tauri.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;

use netscope_core::model::{MonitorHealth, Profile};
use netscope_core::monitor::SupervisorHandle;
use netscope_core::store::{ReadPool, StoreWriter};

use crate::events::NetworkChanged;

pub struct AppState {
    pub reads: ReadPool,
    pub writer: Arc<StoreWriter>,
    /// The network the monitor last reported; `get_overview` reads this.
    pub current_network: Mutex<Option<String>>,
    /// The last `network-changed` payload, for `get_status`.
    network_status: Mutex<Option<NetworkChanged>>,
    /// The supervisor's health channel, for `get_status`.
    monitor_health: Mutex<Option<watch::Receiver<MonitorHealth>>>,
    /// Where a corrupt database was moved at startup, for `get_status`.
    recovered_from: Mutex<Option<String>>,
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
            current_network: Mutex::new(None),
            network_status: Mutex::new(None),
            monitor_health: Mutex::new(None),
            recovered_from: Mutex::new(None),
            supervisor: tokio::sync::Mutex::new(None),
            quitting: AtomicBool::new(false),
            #[cfg(debug_assertions)]
            panic_flag: Arc::default(),
        }
    }

    pub fn current_network(&self) -> Option<String> {
        self.current_network
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_current_network(&self, id: Option<String>) {
        *self
            .current_network
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = id;
    }

    pub fn network_status(&self) -> Option<NetworkChanged> {
        self.network_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_network_status(&self, status: NetworkChanged) {
        *self
            .network_status
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(status);
    }

    /// Keeps the cached payload in step after the user sets a profile.
    pub fn update_network_profile(&self, network_id: &str, profile: Profile) {
        let mut guard = self
            .network_status
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(n) = guard
            .as_mut()
            .filter(|n| n.network_id.as_deref() == Some(network_id))
        {
            n.profile = profile;
        }
    }

    pub fn recovered_from(&self) -> Option<String> {
        self.recovered_from
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_recovered_from(&self, moved_to: Option<String>) {
        *self
            .recovered_from
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = moved_to;
    }

    pub fn set_monitor_health(&self, rx: watch::Receiver<MonitorHealth>) {
        *self
            .monitor_health
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(rx);
    }

    /// The monitor's current health; "starting" until the supervisor exists.
    pub fn monitor_health(&self) -> MonitorHealth {
        self.monitor_health
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or_else(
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
