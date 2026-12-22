//! The device service: the scan gate, the sink that stores a scan's results,
//! the background sweep, the new-device toast and the device commands.
//!
//! Logs carry counts, durations and error codes only, never a MAC, IP or
//! hostname.

use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use netscope_core::discover::enrich::DeviceFacts;
use netscope_core::discover::kind::DeviceKind;
use netscope_core::discover::mac::{format_mac, parse_mac};
use netscope_core::discover::names::NetNames;
use netscope_core::discover::ports::TcpPortProbe;
use netscope_core::discover::scan::{
    run_identify, run_scan, NewDevice, ScanConfig, ScanDeps, ScanProgress, ScanReport, ScanRequest,
    ScanSink,
};
use netscope_core::discover::win::WinLan;
use netscope_core::discover::{ScanError, ScanKind, SweepScope};
use netscope_core::monitor::{system_clock, SystemIface};
use netscope_core::store::{
    DeviceEvent, DeviceJob, DeviceList, DeviceRow, ReadPool, Rotation, StoreError, StoreWriter,
    SweepPlan,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager};
use tauri_specta::Event;
use tokio::sync::Notify;
use tokio::time::{interval_at, Instant, MissedTickBehavior};

use crate::commands::{require_network, write_through, HOME_NEEDS_ROUTER_ID, NO_NETWORK_YET};
use crate::events::{emit, toast, NetworkChanged};
use crate::single_flight::{Admit, SingleFlight};
use crate::state::{lock, AppState};

pub const SCANNING_OFF: &str = "Scanning is off on networks you don't own.";
const COULDNT_SCAN: &str = "Couldn't scan. Try again.";
const COULDNT_READ_DEVICES: &str = "Couldn't read devices.";
const DEVICE_GONE: &str = "That device is no longer on this network.";
const NAME_TOO_LONG: &str = "Names can be up to 64 characters.";
const PICK_TWO: &str = "Pick two different devices on this network.";
const MERGE_OFFLINE: &str = "Pick a device that's offline to merge into this one.";
const MAX_NAME_CHARS: usize = 64;
/// How often the background light sweep runs.
const LIGHT_EVERY: Duration = Duration::from_secs(10 * 60);

/// The devices on a network changed: after the sweep stored them and again
/// after their names and ports did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type, Event)]
pub struct DevicesChanged {
    pub network_id: String,
    /// MACs that were new in this sweep (empty after the identify phase).
    pub new_macs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Type, Event)]
#[tauri_specta(event_name = "device-scan")]
pub struct DeviceScan(pub ScanProgress);

/// Where scans report to. The real one wraps `AppHandle`; tests record calls.
pub trait DeviceEvents: Send + Sync {
    fn progress(&self, p: ScanProgress);
    fn changed(&self, c: DevicesChanged);
    fn toast(&self, body: &str);
}

struct TauriEvents(AppHandle);

impl DeviceEvents for TauriEvents {
    fn progress(&self, p: ScanProgress) {
        emit(&self.0, DeviceScan(p));
    }
    fn changed(&self, c: DevicesChanged) {
        emit(&self.0, c);
    }
    fn toast(&self, body: &str) {
        toast(&self.0, body);
    }
}

/// Until the app wires the real events up.
struct NoEvents;

impl DeviceEvents for NoEvents {
    fn progress(&self, _: ScanProgress) {}
    fn changed(&self, _: DevicesChanged) {}
    fn toast(&self, _: &str) {}
}

type DepsFactory = Arc<dyn Fn() -> ScanDeps + Send + Sync>;

/// The real scanning dependencies.
pub fn real_deps() -> DepsFactory {
    Arc::new(|| ScanDeps {
        lan: Arc::new(WinLan),
        names: Arc::new(NetNames),
        ports: Arc::new(TcpPortProbe),
        iface: Arc::new(SystemIface),
    })
}

/// Who is asking for the gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
    /// The Scan button: joins a running Manual scan of the same network and
    /// scope; waits out anything else.
    Manual(SweepScope),
    /// One device's Identify again: waits for the gate, never joins.
    Identify,
    /// The background scan on a network change: skipped while a Join or
    /// Manual scan of the same network runs, as that scan covers it (and
    /// marks the network `full_done`); waits out anything else.
    Join,
    /// The background light sweep: skipped whenever anything runs.
    Light,
}

impl Who {
    /// What this caller, for `network_id`, does about the run in flight.
    fn admit(self, network_id: &str, (who, id): &(Who, String)) -> Admit {
        let same_network = id == network_id;
        match self {
            Who::Light => Admit::Skip,
            Who::Join if same_network && matches!(who, Who::Join | Who::Manual(_)) => Admit::Skip,
            Who::Manual(_) if *who == self && same_network => Admit::Join,
            _ => Admit::Wait,
        }
    }
}

pub struct DeviceService {
    deps: Mutex<DepsFactory>,
    events: Mutex<Arc<dyn DeviceEvents>>,
    /// The scan or identify in flight, keyed by who started it and its network.
    gate: SingleFlight<(Who, String)>,
    wake: Notify,
    /// Networks that had a Join or Manual scan this session.
    pub full_done: Arc<Mutex<HashSet<String>>>,
}

/// Everything one scan needs once it runs on its own task.
struct Job {
    reads: ReadPool,
    deps: DepsFactory,
    sink: AppSink,
}

impl Job {
    /// Runs `work` on a blocking thread with fresh scan dependencies and the
    /// sink, stamped with the time it starts.
    async fn run_blocking<R: Send + 'static>(
        self,
        work: impl FnOnce(&ScanDeps, &AppSink) -> R + Send + 'static,
    ) -> Result<R, String> {
        let Job { deps, mut sink, .. } = self;
        sink.now_ms = system_clock()();
        let deps = deps();
        tokio::task::spawn_blocking(move || work(&deps, &sink))
            .await
            .map_err(|e| {
                tracing::warn!(error = %e, "device scan task failed");
                COULDNT_SCAN.to_string()
            })
    }
}

impl DeviceService {
    pub fn new(deps: DepsFactory) -> Self {
        Self {
            deps: Mutex::new(deps),
            events: Mutex::new(Arc::new(NoEvents)),
            gate: SingleFlight::new(COULDNT_SCAN, "device scan task failed"),
            wake: Notify::new(),
            full_done: Arc::default(),
        }
    }

    /// Replaces the scanning dependencies (tests).
    pub fn set_deps(&self, deps: DepsFactory) {
        *lock(&self.deps) = deps;
    }

    pub fn set_events(&self, events: Arc<dyn DeviceEvents>) {
        *lock(&self.events) = events;
    }

    /// Asks the background loop for a Join scan (network change, or the user
    /// marked the network Home).
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    fn job(&self, state: &AppState, network_id: &str) -> Job {
        Job {
            reads: state.reads.clone(),
            deps: Arc::clone(&lock(&self.deps)),
            sink: AppSink {
                network_id: network_id.to_string(),
                current: Arc::clone(&state.current_network),
                status: state.network_status_cell(),
                writer: Arc::clone(&state.writer),
                events: Arc::clone(&lock(&self.events)),
                // Stamped when the job runs.
                now_ms: 0,
            },
        }
    }

    /// Runs `start()` as the one scan or identify in flight, or applies the
    /// gate rules (see `Who`); `None` when skipped. The gate is checked again
    /// as the run starts: it may have waited for another, and the network may
    /// have changed or stopped being Home in the meantime.
    async fn through_gate<T, F>(
        &self,
        state: &AppState,
        who: Who,
        network_id: &str,
        start: impl FnOnce() -> F + Send + 'static,
    ) -> Option<Result<T, String>>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let key = (who, network_id.to_string());
        let admit = |running: &(Who, String)| who.admit(network_id, running);
        self.gate
            .run(key, admit, || {
                let gated = regate(state, network_id);
                async move {
                    gated?;
                    start().await
                }
            })
            .await
    }

    /// A sweep of the current network. `None` when it was skipped.
    async fn scan(
        &self,
        state: &AppState,
        who: Who,
        network_id: &str,
        kind: ScanKind,
        scope: SweepScope,
    ) -> Option<Result<ScanReport, String>> {
        let job = self.job(state, network_id);
        let full_done = Arc::clone(&self.full_done);
        self.through_gate(state, who, network_id, move || async move {
            let id = job.sink.network_id.clone();
            let report = scan_job(job, kind, scope).await?;
            if kind != ScanKind::Light {
                lock(&full_done).insert(id);
            }
            Ok(report)
        })
        .await
    }

    /// A background scan (Join or Light), if the gate passes. See `Who` for
    /// what it does about a run in flight.
    pub async fn auto_scan(
        &self,
        state: &AppState,
        kind: ScanKind,
    ) -> Option<Result<ScanReport, String>> {
        let id = match gate(state) {
            Ok(id) => id,
            Err(reason) => {
                tracing::debug!(?kind, reason, "background device scan not started");
                return None;
            }
        };
        if kind == ScanKind::Join && lock(&self.full_done).contains(&id) {
            return None;
        }
        let who = if kind == ScanKind::Join {
            Who::Join
        } else {
            Who::Light
        };
        let r = self.scan(state, who, &id, kind, SweepScope::Capped).await;
        if r.is_none() {
            tracing::debug!(?kind, "background device scan skipped: a scan is running");
        }
        r
    }
}

/// Why the network the monitor reports may not be scanned, in the order the
/// UI explains it, given its last status. On success, the network's id.
fn gate_on<'a>(
    current: Option<&'a str>,
    status: Option<&NetworkChanged>,
) -> Result<&'a str, String> {
    let id = current.ok_or_else(|| NO_NETWORK_YET.to_string())?;
    let Some(status) = status.filter(|n| n.network_id.as_deref() == Some(id)) else {
        return Err(SCANNING_OFF.to_string());
    };
    if status.identity_fallback {
        return Err(HOME_NEEDS_ROUTER_ID.to_string());
    }
    if !status.profile.allows_scanning() {
        return Err(SCANNING_OFF.to_string());
    }
    if status.vpn {
        return Err(ScanError::Vpn.to_string());
    }
    Ok(id)
}

/// Runs `check` on the gate while holding the monitor's current network and
/// status, so nothing is copied.
fn under_gate<R>(
    current: &Mutex<Option<String>>,
    status: &Mutex<Option<NetworkChanged>>,
    check: impl FnOnce(Result<&str, String>) -> R,
) -> R {
    let current = lock(current);
    let status = lock(status);
    check(gate_on(current.as_deref(), status.as_ref()))
}

/// The gate for a run on `network_id`: `NetworkChanged` once the monitor
/// reports another network.
fn gate_matches(gate: Result<&str, String>, network_id: &str) -> Result<(), String> {
    if gate? == network_id {
        Ok(())
    } else {
        Err(ScanError::NetworkChanged.to_string())
    }
}

/// The gate for the current network; on success, its id.
pub(crate) fn gate(state: &AppState) -> Result<String, String> {
    under_gate(&state.current_network, &state.network_status_cell(), |g| {
        g.map(str::to_string)
    })
}

/// The gate again, when a run that may have waited for another one starts.
pub(crate) fn regate(state: &AppState, network_id: &str) -> Result<(), String> {
    under_gate(&state.current_network, &state.network_status_cell(), |g| {
        gate_matches(g, network_id)
    })
}

/// Stores a scan's results and tells the UI.
struct AppSink {
    network_id: String,
    current: Arc<Mutex<Option<String>>>,
    status: Arc<Mutex<Option<NetworkChanged>>>,
    writer: Arc<StoreWriter>,
    events: Arc<dyn DeviceEvents>,
    now_ms: i64,
}

impl AppSink {
    /// Writes `job` through, then tells the UI the devices changed.
    fn write(&self, job: DeviceJob, new_macs: Vec<String>) {
        self.writer.device_job(job);
        self.writer.flush();
        self.events.changed(DevicesChanged {
            network_id: self.network_id.clone(),
            new_macs,
        });
    }
}

impl ScanSink for AppSink {
    /// The whole gate, not just the network id: the user may have marked the
    /// network Not mine, or a VPN may have come up, since the scan began.
    fn still_current(&self) -> bool {
        under_gate(&self.current, &self.status, |g| {
            gate_matches(g, &self.network_id).is_ok()
        })
    }

    fn progress(&self, p: ScanProgress) {
        self.events.progress(p);
    }

    fn apply_sweep(&self, plan: &SweepPlan) {
        let new_macs = plan.new_macs().into_iter().map(format_mac).collect();
        let job = DeviceJob::ApplySweep {
            network_id: self.network_id.clone(),
            plan: plan.clone(),
        };
        self.write(job, new_macs);
    }

    fn apply_facts(
        &self,
        facts: Vec<DeviceFacts>,
        rotations: Vec<Rotation>,
        events: Vec<DeviceEvent>,
    ) {
        let job = DeviceJob::ApplyFacts {
            network_id: self.network_id.clone(),
            now_ms: self.now_ms,
            facts,
            rotations,
            events,
        };
        self.write(job, Vec::new());
    }
}

fn read_failed(e: StoreError) -> String {
    tracing::warn!(error = %e, "device read failed");
    COULDNT_READ_DEVICES.to_string()
}

/// The stored devices of network `id`, as of now.
pub(crate) async fn read_devices(state: &AppState, id: &str) -> Result<DeviceList, String> {
    state
        .reads
        .devices(id, system_clock()())
        .await
        .map_err(read_failed)
}

/// A MAC from the UI; one that does not parse is not on this network.
fn parse_device(mac: &str) -> Result<[u8; 6], String> {
    parse_mac(mac).ok_or_else(|| DEVICE_GONE.to_string())
}

/// ARP probe threads for the background light sweep. Nobody is waiting on it,
/// so it sweeps a /24 in a few waves rather than one, without the 256-thread
/// spike every 10 minutes. Scans someone waits for keep the full pool.
const LIGHT_ARP_THREADS: usize = 48;

/// The scan settings for `kind`.
fn scan_config(kind: ScanKind) -> ScanConfig {
    match kind {
        ScanKind::Light => ScanConfig {
            arp_threads: LIGHT_ARP_THREADS,
            ..ScanConfig::default()
        },
        ScanKind::Join | ScanKind::Manual => ScanConfig::default(),
    }
}

async fn scan_job(job: Job, kind: ScanKind, scope: SweepScope) -> Result<ScanReport, String> {
    let known = job
        .reads
        .known_devices(&job.sink.network_id)
        .await
        .map_err(read_failed)?;
    let events = Arc::clone(&job.sink.events);
    let result = job
        .run_blocking(move |deps, sink| {
            let req = ScanRequest {
                kind,
                scope,
                now_ms: sink.now_ms,
            };
            run_scan(deps, &scan_config(kind), &req, &known, sink)
        })
        .await?;
    match result {
        Ok(report) => {
            tracing::info!(
                ?kind,
                sweep_ms = report.sweep_ms,
                total_ms = report.total_ms,
                found = report.found,
                "device scan finished"
            );
            if !report.new_devices.is_empty() {
                events.toast(&new_device_toast(&report.new_devices));
            }
            Ok(report)
        }
        Err(e) => {
            tracing::warn!(?kind, error = %e, "device scan failed");
            Err(e.to_string())
        }
    }
}

async fn identify_job(job: Job, mac: [u8; 6]) -> Result<(), String> {
    let target = job
        .reads
        .known_device(&job.sink.network_id, mac)
        .await
        .map_err(read_failed)?
        .ok_or_else(|| DEVICE_GONE.to_string())?;
    job.run_blocking(move |deps, sink| run_identify(deps, &ScanConfig::default(), &target, sink))
        .await?
        .map(drop)
        .map_err(|e| {
            tracing::warn!(error = %e, "device identify failed");
            e.to_string()
        })
}

/// The toast text for devices that joined the network.
pub fn new_device_toast(new: &[NewDevice]) -> String {
    match new {
        [d] => {
            let who = match (&d.hostname, &d.vendor) {
                (Some(host), _) => format!("{host} ({})", d.ip),
                (None, Some(vendor)) => format!("{}, {vendor}", d.ip),
                (None, None) if d.private_mac => format!("{}, private MAC", d.ip),
                (None, None) => d.ip.clone(),
            };
            format!("New device on your network: {who}. Do you recognise it?")
        }
        many => format!(
            "{} new devices joined your network. Open Devices to review them.",
            many.len()
        ),
    }
}

/// Runs for the life of the app: a light sweep every 10 minutes, and a Join
/// scan when woken.
pub async fn run_background(app: AppHandle) {
    let state = app.state::<AppState>();
    background_loop(&state, LIGHT_EVERY).await;
}

/// The first Light sweep is one `period` after the start, and a tick missed
/// while a scan ran is dropped rather than made up.
async fn background_loop(state: &AppState, period: Duration) {
    let mut tick = interval_at(Instant::now() + period, period);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                state.devices.auto_scan(state, ScanKind::Light).await;
            }
            () = state.devices.wake.notified() => {
                state.devices.auto_scan(state, ScanKind::Join).await;
            }
        }
    }
}

pub fn use_tauri_events(state: &AppState, app: &AppHandle) {
    state.devices.set_events(Arc::new(TauriEvents(app.clone())));
}

pub async fn list_devices_impl(state: &AppState) -> Result<DeviceList, String> {
    let id = require_network(state)?;
    read_devices(state, &id).await
}

pub async fn scan_devices_impl(state: &AppState, scope: SweepScope) -> Result<ScanReport, String> {
    let id = gate(state)?;
    state
        .devices
        .scan(state, Who::Manual(scope), &id, ScanKind::Manual, scope)
        .await
        .unwrap_or_else(|| Err(COULDNT_SCAN.to_string()))
}

pub async fn identify_device_impl(state: &AppState, mac: &str) -> Result<DeviceRow, String> {
    let id = gate(state)?;
    let parsed = parse_device(mac)?;
    let job = state.devices.job(state, &id);
    state
        .devices
        .through_gate(state, Who::Identify, &id, move || identify_job(job, parsed))
        .await
        .unwrap_or_else(|| Err(COULDNT_SCAN.to_string()))?;
    state
        .reads
        .device(&id, &format_mac(parsed), system_clock()())
        .await
        .map_err(|e| match e {
            StoreError::NotFound => DEVICE_GONE.to_string(),
            e => read_failed(e),
        })
}

pub async fn rename_device_impl(
    state: &AppState,
    mac: &str,
    name: Option<String>,
) -> Result<(), String> {
    let id = require_network(state)?;
    let mac = parse_device(mac)?;
    let name = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
    if name
        .as_ref()
        .is_some_and(|n| n.chars().count() > MAX_NAME_CHARS)
    {
        return Err(NAME_TOO_LONG.to_string());
    }
    write_through(state, |s| {
        s.writer.device_job(DeviceJob::Rename {
            network_id: id,
            mac,
            name,
        })
    })
    .await;
    Ok(())
}

pub async fn set_device_known_impl(state: &AppState, mac: &str, known: bool) -> Result<(), String> {
    let id = require_network(state)?;
    let mac = parse_device(mac)?;
    write_through(state, |s| {
        s.writer.device_job(DeviceJob::SetKnown {
            network_id: id,
            mac,
            known,
        })
    })
    .await;
    Ok(())
}

pub async fn merge_devices_impl(state: &AppState, mac_a: &str, mac_b: &str) -> Result<(), String> {
    let id = require_network(state)?;
    let (Some(a), Some(b)) = (parse_mac(mac_a), parse_mac(mac_b)) else {
        return Err(PICK_TWO.to_string());
    };
    if a == b {
        return Err(PICK_TWO.to_string());
    }
    // The writer treats an unknown MAC as a no-op, so check both exist here.
    let now_ms = system_clock()();
    let mut rows = Vec::with_capacity(2);
    for mac in [a, b] {
        match state.reads.device(&id, &format_mac(mac), now_ms).await {
            Ok(row) => rows.push(row),
            Err(StoreError::NotFound) => return Err(PICK_TWO.to_string()),
            Err(e) => return Err(read_failed(e)),
        }
    }
    // What the UI offers, enforced here too: never the router or this PC, and
    // the row the merge removes (the less recently seen; on a tie, `a`) must
    // be offline, or the next sweep would bring it back as a new device.
    let (ra, rb) = (&rows[0], &rows[1]);
    let gone = if ra.last_seen_ms > rb.last_seen_ms {
        rb
    } else {
        ra
    };
    let infra = |r: &DeviceRow| matches!(r.kind, DeviceKind::Router | DeviceKind::ThisPc);
    if infra(ra) || infra(rb) || gone.online {
        return Err(MERGE_OFFLINE.to_string());
    }
    write_through(state, |s| {
        s.writer.device_job(DeviceJob::Merge {
            network_id: id,
            a,
            b,
        })
    })
    .await;
    Ok(())
}

#[tauri::command]
pub async fn list_devices(state: tauri::State<'_, AppState>) -> Result<DeviceList, String> {
    list_devices_impl(&state).await
}

#[tauri::command]
pub async fn scan_devices(
    state: tauri::State<'_, AppState>,
    scope: SweepScope,
) -> Result<ScanReport, String> {
    scan_devices_impl(&state, scope).await
}

#[tauri::command]
pub async fn identify_device(
    state: tauri::State<'_, AppState>,
    mac: String,
) -> Result<DeviceRow, String> {
    identify_device_impl(&state, &mac).await
}

#[tauri::command]
pub async fn rename_device(
    state: tauri::State<'_, AppState>,
    mac: String,
    name: Option<String>,
) -> Result<(), String> {
    rename_device_impl(&state, &mac, name).await
}

#[tauri::command]
pub async fn set_device_known(
    state: tauri::State<'_, AppState>,
    mac: String,
    known: bool,
) -> Result<(), String> {
    set_device_known_impl(&state, &mac, known).await
}

#[tauri::command]
pub async fn merge_devices(
    state: tauri::State<'_, AppState>,
    mac_a: String,
    mac_b: String,
) -> Result<(), String> {
    merge_devices_impl(&state, &mac_a, &mac_b).await
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use netscope_core::discover::fake::{ip, mac, FakeLan, FakeNames, FakePorts, GW};
    use netscope_core::discover::scan::{NewDevice, ScanDeps, ScanProgress};
    use netscope_core::discover::{ScanError, ScanKind, SweepScope};
    use netscope_core::model::Profile;

    use super::*;
    use crate::commands::{HOME_NEEDS_ROUTER_ID, NO_NETWORK_YET};
    use crate::events::NetworkChanged;
    use crate::state::AppState;
    use crate::test_support::{home_status, temp_state, HomeIface};

    const NET: &str = "net-a";

    fn mac_text(n: u8) -> String {
        format_mac(mac(n))
    }

    #[derive(Debug, Clone, PartialEq)]
    enum Ev {
        Progress(ScanProgress),
        Changed(DevicesChanged),
        Toast(String),
    }

    #[derive(Default)]
    struct RecordingEvents(Mutex<Vec<Ev>>);

    impl RecordingEvents {
        fn all(&self) -> Vec<Ev> {
            self.0.lock().unwrap().clone()
        }
        fn changed(&self) -> Vec<DevicesChanged> {
            self.all()
                .into_iter()
                .filter_map(|e| match e {
                    Ev::Changed(c) => Some(c),
                    _ => None,
                })
                .collect()
        }
        fn toasts(&self) -> Vec<String> {
            self.all()
                .into_iter()
                .filter_map(|e| match e {
                    Ev::Toast(t) => Some(t),
                    _ => None,
                })
                .collect()
        }
    }

    impl DeviceEvents for RecordingEvents {
        fn progress(&self, p: ScanProgress) {
            self.0.lock().unwrap().push(Ev::Progress(p));
        }
        fn changed(&self, c: DevicesChanged) {
            self.0.lock().unwrap().push(Ev::Changed(c));
        }
        fn toast(&self, body: &str) {
            self.0.lock().unwrap().push(Ev::Toast(body.to_string()));
        }
    }

    struct Fx {
        _dir: tempfile::TempDir,
        state: AppState,
        lan: Arc<FakeLan>,
        events: Arc<RecordingEvents>,
    }

    fn lan_with(devices: &[u8]) -> FakeLan {
        devices
            .iter()
            .fold(FakeLan::default().answer(ip(1), GW), |lan, n| {
                lan.answer(ip(*n), mac(*n))
            })
    }

    fn use_lan(state: &AppState, lan: &Arc<FakeLan>) {
        let lan = Arc::clone(lan);
        state.devices.set_deps(Arc::new(move || ScanDeps {
            lan: lan.clone(),
            names: Arc::new(FakeNames::default().rdns(ip(30), "tv.lan")),
            ports: Arc::new(FakePorts::default()),
            iface: Arc::new(HomeIface),
        }));
    }

    fn status(profile: Profile, vpn: bool, fallback: bool) -> NetworkChanged {
        NetworkChanged {
            vpn,
            identity_fallback: fallback,
            ..home_status(NET, profile)
        }
    }

    fn fx(lan: FakeLan) -> Fx {
        let (dir, state) = temp_state();
        let lan = Arc::new(lan);
        let events = Arc::new(RecordingEvents::default());
        use_lan(&state, &lan);
        state.devices.set_events(events.clone());
        state.set_current_network(Some(NET.into()));
        state.set_network_status(status(Profile::Home, false, false));
        Fx {
            _dir: dir,
            state,
            lan,
            events,
        }
    }

    async fn wait_for(what: &str, cond: impl Fn() -> bool) {
        for _ in 0..3000 {
            if cond() {
                return;
            }
            tokio::task::yield_now().await;
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("timed out waiting for {what}");
    }

    #[tokio::test]
    async fn the_background_sweep_probes_on_fewer_threads_than_a_manual_scan() {
        // Every probe takes a while, so a sweep keeps all its workers busy.
        let slow = || lan_with(&[20]).delay(Duration::from_millis(50));
        let light = fx(slow());
        light
            .state
            .devices
            .auto_scan(&light.state, ScanKind::Light)
            .await
            .expect("the light sweep ran")
            .unwrap();
        let manual = fx(slow());
        scan_devices_impl(&manual.state, SweepScope::Capped)
            .await
            .unwrap();
        let (light, manual) = (light.lan.max_in_flight(), manual.lan.max_in_flight());
        assert!(light <= LIGHT_ARP_THREADS, "light sweep: {light} in flight");
        assert!(
            manual > LIGHT_ARP_THREADS,
            "manual scan: {manual} in flight"
        );
    }

    #[tokio::test]
    async fn scanning_is_refused_off_home_networks() {
        let fx = fx(lan_with(&[20]));
        for profile in [Profile::Unknown, Profile::NotMine] {
            fx.state.set_network_status(status(profile, false, false));
            let r = scan_devices_impl(&fx.state, SweepScope::Capped).await;
            assert_eq!(r, Err(SCANNING_OFF.to_string()));
        }
        assert_eq!(SCANNING_OFF, "Scanning is off on networks you don't own.");
        assert_eq!(fx.lan.resolve_calls(), 0);
    }

    #[tokio::test]
    async fn scanning_is_refused_on_a_fallback_identity_network() {
        let fx = fx(lan_with(&[20]));
        fx.state
            .set_network_status(status(Profile::Home, false, true));
        let r = scan_devices_impl(&fx.state, SweepScope::Capped).await;
        assert_eq!(r, Err(HOME_NEEDS_ROUTER_ID.to_string()));
        assert_eq!(fx.lan.resolve_calls(), 0);
    }

    #[tokio::test]
    async fn scanning_is_paused_under_a_vpn() {
        let fx = fx(lan_with(&[20]));
        fx.state
            .set_network_status(status(Profile::Home, true, false));
        let r = scan_devices_impl(&fx.state, SweepScope::Capped).await;
        assert_eq!(r, Err(ScanError::Vpn.to_string()));
        assert_eq!(fx.lan.resolve_calls(), 0);
    }

    #[tokio::test]
    async fn scan_writes_devices_and_emits_changed_twice() {
        let fx = fx(lan_with(&[20, 21]));
        let report = scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        assert_eq!(report.found, 3);
        let list = list_devices_impl(&fx.state).await.unwrap();
        assert_eq!(list.devices.len(), 3);
        let changed = fx.events.changed();
        assert_eq!(changed.len(), 2);
        assert!(changed.iter().all(|c| c.network_id == NET));
        assert!(fx
            .events
            .all()
            .iter()
            .any(|e| matches!(e, Ev::Progress(p) if p.done == p.total)));
        // Baseline: nothing is new.
        assert!(fx.events.toasts().is_empty());
    }

    #[tokio::test]
    async fn second_manual_scan_joins_the_running_one() {
        let fx = fx(lan_with(&[20]).delay(Duration::from_millis(15)));
        let (a, b) = tokio::join!(
            scan_devices_impl(&fx.state, SweepScope::Capped),
            scan_devices_impl(&fx.state, SweepScope::Capped),
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a, b);
        assert_eq!(fx.lan.resolve_calls(), a.addresses as usize);
    }

    #[tokio::test]
    async fn a_full_scan_waits_out_a_running_capped_scan_then_runs() {
        let fx = fx(lan_with(&[20]).delay(Duration::from_millis(15)));
        let (capped, full) =
            tokio::join!(scan_devices_impl(&fx.state, SweepScope::Capped), async {
                sweeping(&fx.lan).await;
                scan_devices_impl(&fx.state, SweepScope::Full).await
            },);
        let (capped, full) = (capped.unwrap(), full.unwrap());
        // Two sweeps ran: the Full one did not take the Capped one's result.
        assert_eq!(
            fx.lan.resolve_calls(),
            (capped.addresses + full.addresses) as usize
        );
    }

    #[tokio::test]
    async fn a_wake_while_another_networks_scan_runs_scans_the_new_network_after_it() {
        let fx = fx(lan_with(&[20]).delay(Duration::from_millis(30)));
        tokio::select! {
            () = background_loop(&fx.state, LIGHT_EVERY) => unreachable!("the loop never ends"),
            () = async {
                let (manual, ()) = tokio::join!(
                    scan_devices_impl(&fx.state, SweepScope::Capped),
                    async {
                        sweeping(&fx.lan).await;
                        fx.state.set_current_network(Some("net-b".into()));
                        fx.state.set_network_status(home_status("net-b", Profile::Home));
                        fx.state.devices.wake();
                    },
                );
                assert_eq!(manual, Err(ScanError::NetworkChanged.to_string()));
                wait_for("the join scan of net-b", || {
                    fx.state.devices.full_done.lock().unwrap().contains("net-b")
                })
                .await;
            } => {}
        }
        assert!(!fx
            .state
            .reads
            .known_devices("net-b")
            .await
            .unwrap()
            .is_empty());
        assert!(fx.state.reads.known_devices(NET).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn background_sweep_is_skipped_while_a_scan_runs() {
        let fx = fx(lan_with(&[20]).delay(Duration::from_millis(15)));
        let (manual, light) = tokio::join!(
            scan_devices_impl(&fx.state, SweepScope::Capped),
            fx.state.devices.auto_scan(&fx.state, ScanKind::Light),
        );
        let report = manual.unwrap();
        assert!(light.is_none(), "the background sweep must be skipped");
        assert_eq!(fx.lan.resolve_calls(), report.addresses as usize);
    }

    #[tokio::test]
    async fn manual_scan_waits_out_a_running_background_scan_then_runs() {
        let fx = fx(lan_with(&[20]).delay(Duration::from_millis(5)));
        let (light, manual) = tokio::join!(
            fx.state.devices.auto_scan(&fx.state, ScanKind::Join),
            scan_devices_impl(&fx.state, SweepScope::Capped),
        );
        let light = light.unwrap().unwrap();
        let manual = manual.unwrap();
        assert_eq!(
            fx.lan.resolve_calls(),
            (light.addresses + manual.addresses) as usize
        );
    }

    #[tokio::test]
    async fn network_change_during_scan_discards_results() {
        let fx = fx(lan_with(&[20, 21]).delay(Duration::from_millis(30)));
        let (r, ()) = tokio::join!(scan_devices_impl(&fx.state, SweepScope::Capped), async {
            sweeping(&fx.lan).await;
            fx.state.set_current_network(Some("net-b".into()));
        });
        assert_eq!(r, Err(ScanError::NetworkChanged.to_string()));
        assert!(fx.state.reads.known_devices(NET).await.unwrap().is_empty());
        assert!(fx
            .state
            .reads
            .known_devices("net-b")
            .await
            .unwrap()
            .is_empty());
        assert!(fx.events.changed().is_empty());
    }

    #[tokio::test]
    async fn leaving_home_or_starting_a_vpn_mid_scan_discards_results() {
        for leave in [
            status(Profile::NotMine, false, false),
            status(Profile::Home, true, false),
            status(Profile::Home, false, true),
        ] {
            let fx = fx(lan_with(&[20, 21]).delay(Duration::from_millis(30)));
            let (r, ()) = tokio::join!(scan_devices_impl(&fx.state, SweepScope::Capped), async {
                sweeping(&fx.lan).await;
                fx.state.set_network_status(leave.clone());
            });
            assert_eq!(r, Err(ScanError::NetworkChanged.to_string()), "{leave:?}");
            assert!(fx.state.reads.known_devices(NET).await.unwrap().is_empty());
            assert!(fx.events.changed().is_empty());
        }
    }

    /// Every address of the test /24 except this PC's.
    const SWEPT: usize = 253;

    /// Returns once a scan has started its ARP sweep on `lan`.
    async fn sweeping(lan: &FakeLan) {
        while lan.resolve_calls() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    #[tokio::test]
    async fn a_waiting_manual_scan_is_refused_once_the_network_is_not_mine() {
        let fx = fx(lan_with(&[20]).delay(Duration::from_millis(100)));
        let (join, manual, ()) = tokio::join!(
            fx.state.devices.auto_scan(&fx.state, ScanKind::Join),
            scan_devices_impl(&fx.state, SweepScope::Capped),
            async {
                sweeping(&fx.lan).await;
                fx.state.update_network_profile(NET, Profile::NotMine);
            },
        );
        assert_eq!(manual, Err(SCANNING_OFF.to_string()));
        // The running Join stopped too, and only it touched the network.
        assert_eq!(join, Some(Err(ScanError::NetworkChanged.to_string())));
        assert_eq!(fx.lan.resolve_calls(), SWEPT);
        assert!(fx.state.reads.known_devices(NET).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_waiting_manual_scan_is_refused_once_the_network_changed() {
        let fx = fx(lan_with(&[20]).delay(Duration::from_millis(100)));
        let (_, manual, ()) = tokio::join!(
            fx.state.devices.auto_scan(&fx.state, ScanKind::Join),
            scan_devices_impl(&fx.state, SweepScope::Capped),
            async {
                sweeping(&fx.lan).await;
                fx.state.set_current_network(Some("net-b".into()));
                fx.state
                    .set_network_status(home_status("net-b", Profile::Home));
            },
        );
        assert_eq!(manual, Err(ScanError::NetworkChanged.to_string()));
        assert_eq!(fx.lan.resolve_calls(), SWEPT);
    }

    #[tokio::test]
    async fn a_waiting_identify_is_refused_once_the_network_is_not_mine() {
        let fx = fx(lan_with(&[30]));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        let slow = Arc::new(lan_with(&[30]).delay(Duration::from_millis(100)));
        use_lan(&fx.state, &slow);
        let tv = mac_text(30);
        let (_, identify, ()) = tokio::join!(
            fx.state.devices.auto_scan(&fx.state, ScanKind::Light),
            identify_device_impl(&fx.state, &tv),
            async {
                sweeping(&slow).await;
                fx.state.update_network_profile(NET, Profile::NotMine);
            },
        );
        assert_eq!(identify, Err(SCANNING_OFF.to_string()));
        // Only the Light sweep reached the network; identify never resolved.
        assert_eq!(slow.resolve_calls(), SWEPT);
    }

    #[tokio::test]
    async fn identify_refuses_a_device_whose_address_now_belongs_to_another() {
        let fx = fx(lan_with(&[30]));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        // The TV left; its address went to another device.
        let moved = Arc::new(FakeLan::default().answer(ip(1), GW).answer(ip(30), mac(31)));
        use_lan(&fx.state, &moved);
        let before = list_devices_impl(&fx.state).await.unwrap();
        let r = identify_device_impl(&fx.state, &mac_text(30)).await;
        assert_eq!(
            r,
            Err(
                "That device isn't answering at its last address. Scan the network to find it again."
                    .to_string()
            )
        );
        assert_eq!(moved.resolve_calls(), 1);
        let after = list_devices_impl(&fx.state).await.unwrap();
        assert_eq!(after.devices, before.devices);
    }

    #[tokio::test]
    async fn baseline_scan_does_not_toast_and_a_later_new_device_does() {
        let fx = fx(lan_with(&[20]));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        assert!(fx.events.toasts().is_empty());

        use_lan(&fx.state, &Arc::new(lan_with(&[20, 30])));
        let report = scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        assert_eq!(report.new_devices.len(), 1);
        let toasts = fx.events.toasts();
        assert_eq!(toasts.len(), 1);
        assert!(toasts[0].starts_with("New device on your network: "));
        assert!(toasts[0].contains("192.168.0.30"));
        assert!(toasts[0].ends_with("Do you recognise it?"));
        // The toast comes last.
        assert_eq!(fx.events.all().last(), Some(&Ev::Toast(toasts[0].clone())));
    }

    fn nd(ip: &str, vendor: Option<&str>, hostname: Option<&str>, private_mac: bool) -> NewDevice {
        NewDevice {
            mac: "AA:BB:CC:DD:EE:FF".into(),
            ip: ip.into(),
            vendor: vendor.map(Into::into),
            hostname: hostname.map(Into::into),
            private_mac,
        }
    }

    #[test]
    fn new_device_toast_copy_one_and_many() {
        assert_eq!(
            new_device_toast(&[nd("192.168.0.9", None, None, true)]),
            "New device on your network: 192.168.0.9, private MAC. Do you recognise it?"
        );
        assert_eq!(
            new_device_toast(&[nd("192.168.0.9", Some("Acme"), Some("tv"), false)]),
            "New device on your network: tv (192.168.0.9). Do you recognise it?"
        );
        assert_eq!(
            new_device_toast(&[nd("192.168.0.9", Some("Acme"), None, false)]),
            "New device on your network: 192.168.0.9, Acme. Do you recognise it?"
        );
        let three = [
            nd("192.168.0.9", None, None, true),
            nd("192.168.0.10", None, None, true),
            nd("192.168.0.11", None, None, true),
        ];
        assert_eq!(
            new_device_toast(&three),
            "3 new devices joined your network. Open Devices to review them."
        );
    }

    #[tokio::test]
    async fn rename_trims_clears_and_limits_to_64() {
        let fx = fx(lan_with(&[20]));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        let m = mac_text(20);
        async fn name(state: &AppState, m: &str) -> Option<String> {
            let list = list_devices_impl(state).await.unwrap();
            list.devices
                .into_iter()
                .find(|d| d.mac == m)
                .unwrap()
                .user_name
        }

        rename_device_impl(&fx.state, &m, Some("  Kitchen TV  ".into()))
            .await
            .unwrap();
        assert_eq!(name(&fx.state, &m).await.as_deref(), Some("Kitchen TV"));

        rename_device_impl(&fx.state, &m, Some("   ".into()))
            .await
            .unwrap();
        assert_eq!(name(&fx.state, &m).await, None);

        rename_device_impl(&fx.state, &m, Some("A".repeat(64)))
            .await
            .unwrap();
        assert_eq!(name(&fx.state, &m).await, Some("A".repeat(64)));

        let err = rename_device_impl(&fx.state, &m, Some("A".repeat(65)))
            .await
            .unwrap_err();
        assert_eq!(err, "Names can be up to 64 characters.");
        assert_eq!(name(&fx.state, &m).await, Some("A".repeat(64)));

        rename_device_impl(&fx.state, &m, None).await.unwrap();
        assert_eq!(name(&fx.state, &m).await, None);
    }

    async fn last_kind(state: &AppState) -> Option<ScanKind> {
        list_devices_impl(state)
            .await
            .unwrap()
            .last_scan
            .map(|s| s.kind)
    }

    #[tokio::test]
    async fn set_known_is_written_through() {
        let fx = fx(lan_with(&[20]));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        set_device_known_impl(&fx.state, &mac_text(20), true)
            .await
            .unwrap();
        let list = list_devices_impl(&fx.state).await.unwrap();
        assert!(
            list.devices
                .iter()
                .find(|d| d.mac == mac_text(20))
                .unwrap()
                .known
        );
    }

    #[tokio::test]
    async fn merge_of_the_same_device_is_refused() {
        let fx = fx(lan_with(&[20, 21]));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        // 21 goes offline, so it can be merged into 20.
        use_lan(&fx.state, &Arc::new(lan_with(&[20])));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        let msg = "Pick two different devices on this network.".to_string();
        let a = mac_text(20);
        assert_eq!(
            merge_devices_impl(&fx.state, &a, &a.to_lowercase()).await,
            Err(msg.clone())
        );
        assert_eq!(
            merge_devices_impl(&fx.state, &a, &mac_text(99)).await,
            Err(msg)
        );
        assert_eq!(list_devices_impl(&fx.state).await.unwrap().devices.len(), 3);
        merge_devices_impl(&fx.state, &a, &mac_text(21))
            .await
            .unwrap();
        assert_eq!(list_devices_impl(&fx.state).await.unwrap().devices.len(), 2);
    }

    #[tokio::test]
    async fn merge_is_refused_for_the_router_this_pc_or_a_device_still_online() {
        let pc = mac(200);
        let fx = fx(lan_with(&[20, 21, 22]).own(pc));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        // 22 goes offline; 20 and 21 are still online.
        use_lan(&fx.state, &Arc::new(lan_with(&[20, 21]).own(pc)));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        let offline = "Pick a device that's offline to merge into this one.".to_string();
        let (a, b, gone) = (mac_text(20), mac_text(21), mac_text(22));
        for (x, y) in [
            (a.clone(), format_mac(GW)),
            (format_mac(GW), gone.clone()),
            (a.clone(), format_mac(pc)),
            (format_mac(pc), gone.clone()),
            (a.clone(), b.clone()),
            (b.clone(), a.clone()),
        ] {
            assert_eq!(
                merge_devices_impl(&fx.state, &x, &y).await,
                Err(offline.clone()),
                "{x} {y}"
            );
        }
        let count = || async { list_devices_impl(&fx.state).await.unwrap().devices.len() };
        assert_eq!(count().await, 5);
        // The offline one merges in, whichever side it is on.
        merge_devices_impl(&fx.state, &gone, &a).await.unwrap();
        assert_eq!(count().await, 4);
        let list = list_devices_impl(&fx.state).await.unwrap();
        assert!(list.devices.iter().any(|d| d.mac == a));
        assert!(!list.devices.iter().any(|d| d.mac == gone));
    }

    #[tokio::test]
    async fn identify_returns_the_refreshed_device() {
        let fx = fx(lan_with(&[30]));
        scan_devices_impl(&fx.state, SweepScope::Capped)
            .await
            .unwrap();
        let row = identify_device_impl(&fx.state, &mac_text(30))
            .await
            .unwrap();
        assert_eq!(row.mac, mac_text(30));
        assert_eq!(row.hostname.as_deref(), Some("tv.lan"));
    }

    #[tokio::test]
    async fn list_devices_without_a_network_says_no_network_yet() {
        let fx = fx(lan_with(&[20]));
        fx.state.set_current_network(None);
        assert_eq!(
            list_devices_impl(&fx.state).await,
            Err(NO_NETWORK_YET.to_string())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn background_runs_light_every_10_minutes_and_join_once_on_wake() {
        let fx = fx(lan_with(&[20]));
        tokio::select! {
            () = background_loop(&fx.state, LIGHT_EVERY) => unreachable!("the loop never ends"),
            () = async {
                // Nothing runs before the first tick or a wake.
                tokio::time::advance(Duration::from_secs(1)).await;
                assert!(fx.events.changed().is_empty());

                fx.state.devices.wake();
                wait_for("the join scan", || fx.events.changed().len() == 2).await;
                assert_eq!(last_kind(&fx.state).await, Some(ScanKind::Join));
                assert!(fx.state.devices.full_done.lock().unwrap().contains(NET));

                // A second wake for the same network does nothing.
                fx.state.devices.wake();
                for _ in 0..50 {
                    tokio::task::yield_now().await;
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(fx.events.changed().len(), 2);

                // Just short of 10 minutes: still nothing.
                tokio::time::advance(LIGHT_EVERY - Duration::from_secs(2)).await;
                for _ in 0..50 {
                    tokio::task::yield_now().await;
                }
                assert_eq!(fx.events.changed().len(), 2);

                tokio::time::advance(Duration::from_secs(2)).await;
                wait_for("the first light scan", || fx.events.changed().len() == 4).await;
                assert_eq!(last_kind(&fx.state).await, Some(ScanKind::Light));

                tokio::time::advance(LIGHT_EVERY).await;
                wait_for("the second light scan", || fx.events.changed().len() == 6).await;
            } => {}
        }
    }
}
