//! The live monitor: tick loop, store writes and the supervisor around them.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::model::{LayerState, NetworkId, SampleKind};
use crate::net::iface::{current_iface, IfaceError, IfaceInfo};
use crate::net::link::LinkReader;
use crate::probe::Prober;
use crate::store::StoreWriter;

pub mod detector;
pub mod record;
pub(crate) mod runner;
pub mod supervisor;
#[cfg(test)]
pub(crate) mod test_support;
pub mod tick;

pub use detector::{CloseReason, Detector, DetectorEvent, Thresholds, Tick};
pub use supervisor::{spawn_supervised, SupervisorHandle};
pub use tick::{run_tick, NetCtx, RouterMode};

/// The monitor's tick length in milliseconds.
pub(crate) const TICK_MS: i64 = 5_000;

/// Millisecond clock used for every `ts_ms` and the heartbeat.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Wall-clock milliseconds since the Unix epoch.
pub fn system_clock() -> Clock {
    Arc::new(|| chrono::Utc::now().timestamp_millis())
}

/// Where the monitor reads the default interface from.
pub trait IfaceSource: Send + Sync + 'static {
    fn current(&self) -> Result<IfaceInfo, IfaceError>;
}

/// Reads the real OS interface.
pub struct SystemIface;

impl IfaceSource for SystemIface {
    fn current(&self) -> Result<IfaceInfo, IfaceError> {
        current_iface()
    }
}

/// How blocking calls are run. Production always uses `Blocking`; `Inline`
/// exists only so paused-time tests are deterministic (tokio's auto-advance
/// would otherwise fire timeouts while a `spawn_blocking` task is running).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeExec {
    Blocking,
    #[cfg(test)]
    Inline,
}

#[derive(Clone)]
pub struct MonitorConfig {
    pub anchors: [IpAddr; 2],
    pub thresholds: Thresholds,
    pub tick: Duration,
    pub probe_timeout: Duration,
    pub probe_exec: ProbeExec,
    /// When set, every closed incident is dumped here as a JSON fixture.
    /// The caller decides this (e.g. from `NETSCOPE_RECORD`); core never reads
    /// the environment.
    pub record_dir: Option<PathBuf>,
    /// Test hook: the first tick waits on this before probing.
    #[cfg(test)]
    pub(crate) stall: Option<Arc<tokio::sync::Notify>>,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            anchors: [IpAddr::from([1, 1, 1, 1]), IpAddr::from([8, 8, 8, 8])],
            thresholds: Thresholds::default(),
            tick: Duration::from_millis(TICK_MS as u64),
            probe_timeout: Duration::from_secs(1),
            probe_exec: ProbeExec::Blocking,
            record_dir: None,
            #[cfg(test)]
            stall: None,
        }
    }
}

pub struct MonitorDeps {
    pub prober: Arc<dyn Prober>,
    pub link: Arc<dyn LinkReader>,
    pub iface: Arc<dyn IfaceSource>,
    pub store: Arc<StoreWriter>,
    pub net_changes: mpsc::Receiver<()>,
    pub clock: Clock,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct TickSummary {
    pub network_id: NetworkId,
    pub ts_ms: i64,
    pub states: BTreeMap<SampleKind, LayerState>,
    pub values: BTreeMap<SampleKind, Option<f64>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MonitorEvent {
    Tick(TickSummary),
    Detector(DetectorEvent),
    NetworkChanged {
        network_id: Option<NetworkId>,
        label: String,
        vpn: bool,
        /// The id came from the gateway IP and adapter (no MAC readable).
        identity_fallback: bool,
    },
    NoNetwork,
    RestartStorm {
        count: u32,
    },
}
