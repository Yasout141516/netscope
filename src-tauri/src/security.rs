//! The security service: runs the read-only checks on the Home network and
//! serves their findings.
//!
//! Logs carry counts and error kinds only, never a device name, MAC, IP, SSID
//! or UPnP mapping description.

use std::future::Future;
use std::net::Ipv4Addr;
use std::pin::Pin;

use netscope_core::discover::SweepScope;
use netscope_core::monitor::system_clock;
use netscope_core::security::rules::evaluate;
use netscope_core::security::upnp::{probe, ProbeLimits};
use netscope_core::security::words::copy;
use netscope_core::security::{
    gateway, present, FindingKind, FindingStatus, SecurityFacts, Severity, UpnpOutcome, WifiFacts,
};
use netscope_core::store::{
    DeviceList, DeviceRow, PortInfo, SecurityRecord, StoreError, StoredFinding, HOUR_MS,
};
use serde::Serialize;
use specta::Type;

use crate::commands::{require_home, write_through};
use crate::devices::{gate, read_devices, regate, scan_devices_impl, set_device_known_impl};
use crate::state::AppState;

pub const SECURITY_NOT_HOME: &str = "Security checks run on networks you've marked as home.";
const NO_ROUTER: &str = "Couldn't find your router in the scan.";
const CANT_MARK: &str = "This finding can't be marked.";
const COULDNT_READ: &str = "Couldn't read security results.";
const COULDNT_OPEN: &str = "Couldn't open your router's page.";
const COULDNT_SAVE: &str = "Couldn't save that. Try again.";
/// A check older than this is stale: the screen runs a new one on open.
const STALE_AFTER_MS: i64 = HOUR_MS;

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct FindingView {
    pub kind: FindingKind,
    pub target: String,
    pub severity: Severity,
    pub status: FindingStatus,
    pub title: String,
    pub place: String,
    pub what: String,
    pub why: String,
    pub todo: String,
    pub first_seen_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct ExposureRow {
    pub name: String,
    pub ip: String,
    pub mac: String,
    pub private_mac: bool,
    pub ports: Vec<PortInfo>,
    pub worst: Option<Severity>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct SecurityView {
    pub checked_ms: Option<i64>,
    pub stale: bool,
    pub devices_checked: u32,
    pub has_router: bool,
    pub wifi_checked: bool,
    pub open_review: u32,
    pub findings: Vec<FindingView>,
    pub exposure: Vec<ExposureRow>,
}

/// Looks for a UPnP gateway at the router. The real one sends packets; tests
/// inject a fake so they never touch the network. `Failed` means the probe
/// itself failed to run (no socket, no search sent, a panicked task), which
/// says nothing about the router.
pub trait UpnpProbe: Send + Sync {
    fn probe(&self, gateway: Ipv4Addr) -> Pin<Box<dyn Future<Output = UpnpOutcome> + Send + '_>>;
}

/// Opens a URL in the default browser.
pub trait UrlOpener: Send + Sync {
    fn open(&self, url: &str) -> Result<(), String>;
}

/// The real probe: the blocking client on a blocking thread.
pub struct RealUpnp;

impl UpnpProbe for RealUpnp {
    fn probe(&self, gateway: Ipv4Addr) -> Pin<Box<dyn Future<Output = UpnpOutcome> + Send + '_>> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || probe(gateway, &ProbeLimits::default()))
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(panicked = e.is_panic(), "upnp probe task failed");
                    UpnpOutcome::Failed
                })
        })
    }
}

/// The real opener: the opener plugin, used from Rust only.
pub struct RealOpener(pub tauri::AppHandle);

impl UrlOpener for RealOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        use tauri_plugin_opener::OpenerExt;
        self.0
            .opener()
            .open_url(url, None::<&str>)
            .map_err(|e| e.to_string())
    }
}

fn read_failed(e: StoreError) -> String {
    tracing::warn!(error = %e, "security read failed");
    COULDNT_READ.to_string()
}

/// The current network's id, only while it is marked Home.
fn home_network(state: &AppState) -> Result<String, String> {
    require_home(state, SECURITY_NOT_HOME)
}

fn finding_view(s: &StoredFinding) -> FindingView {
    let c = copy(&s.finding);
    FindingView {
        kind: s.finding.kind,
        target: s.finding.target.clone(),
        severity: s.finding.severity,
        status: s.status,
        title: c.title,
        place: c.place,
        what: c.what,
        why: c.why,
        todo: c.todo,
        first_seen_ms: s.first_seen_ms,
    }
}

/// Whether `f` is about the device `mac`.
fn is_about(f: &StoredFinding, mac: &str) -> bool {
    let d = &f.finding.detail;
    d.device.as_ref().is_some_and(|r| r.mac == mac)
        || d.macs.iter().any(|m| m == mac)
        || f.finding.target == mac
}

fn exposure_row(d: &DeviceRow, findings: &[StoredFinding]) -> Option<ExposureRow> {
    let worst = findings
        .iter()
        .filter(|f| is_about(f, &d.mac))
        .map(|f| f.finding.severity)
        .max();
    (!d.ports.is_empty() || worst.is_some()).then(|| ExposureRow {
        name: d.display_name.clone(),
        ip: d.ip.clone(),
        mac: d.mac.clone(),
        private_mac: d.private_mac,
        ports: d.ports.clone(),
        worst,
    })
}

/// Reads the network's devices and last check, and builds the view.
async fn build_view(state: &AppState, id: &str) -> Result<SecurityView, String> {
    let list = read_devices(state, id).await?;
    let record = state.reads.security_record(id).await.map_err(read_failed)?;
    Ok(view_from(&list, record))
}

/// The view of the last check, `record`, over the network's devices.
fn view_from(list: &DeviceList, record: Option<SecurityRecord>) -> SecurityView {
    let now = system_clock()();
    let (checked_ms, stored) = match record {
        Some(r) => (Some(r.checked_ms), r.findings),
        None => (None, Vec::new()),
    };
    // The devices the rules judged on their ports, and the router among them.
    let shown = || present(&list.devices);
    let has_kind = |k: FindingKind| stored.iter().any(|f| f.finding.kind == k);
    SecurityView {
        checked_ms,
        stale: checked_ms.is_none_or(|c| now - c > STALE_AFTER_MS),
        devices_checked: shown().count() as u32,
        has_router: gateway(&list.devices).is_some(),
        // The rules emit a WPS finding exactly when they were given Wi-Fi
        // facts, so this says whether the Wi-Fi was read in the last check.
        wifi_checked: has_kind(FindingKind::WpsOn) || has_kind(FindingKind::WpsOff),
        open_review: stored
            .iter()
            .filter(|f| f.finding.severity == Severity::Review && f.status == FindingStatus::Open)
            .count() as u32,
        findings: stored.iter().map(finding_view).collect(),
        exposure: shown().filter_map(|d| exposure_row(d, &stored)).collect(),
    }
}

/// The BSSes of the network this PC is on, when there is a current SSID and a
/// stored scan that saw it.
async fn wifi_facts(state: &AppState, id: &str) -> Option<WifiFacts> {
    let deps = state.wifi.deps();
    let current = tokio::task::spawn_blocking(move || deps.api.current())
        .await
        .ok()?
        .ok()?;
    let ssid = current.ssid?;
    let scan = state.reads.latest_wifi_scan(id).await.ok()??;
    let bss: Vec<_> = scan
        .bss
        .into_iter()
        .filter(|b| b.ssid.as_deref() == Some(ssid.as_str()))
        .collect();
    (!bss.is_empty()).then_some(WifiFacts { ssid, bss })
}

pub async fn get_security_impl(state: &AppState) -> Result<SecurityView, String> {
    let id = home_network(state)?;
    build_view(state, &id).await
}

/// The sidebar badge: how many of the last check's Review findings are open.
/// 0 with no network or off a Home network, where there is nothing to badge.
pub async fn get_security_badge_impl(state: &AppState) -> Result<u32, String> {
    let Ok(id) = home_network(state) else {
        return Ok(0);
    };
    state
        .reads
        .open_review_count(&id)
        .await
        .map_err(read_failed)
}

pub async fn run_security_check_impl(
    state: &AppState,
    upnp: &dyn UpnpProbe,
) -> Result<SecurityView, String> {
    let id = gate(state)?;
    // One check at a time: a second caller gets what is stored.
    let Ok(_running) = state.security_busy.try_lock() else {
        return build_view(state, &id).await;
    };
    scan_devices_impl(state, SweepScope::Capped).await?;
    regate(state, &id)?;

    let mut list = read_devices(state, &id).await?;
    let mut facts = SecurityFacts {
        devices: std::mem::take(&mut list.devices),
        wifi: None,
        upnp: UpnpOutcome::Skipped,
    };
    // The router only when this check's scan saw it.
    let gateway_ip = facts.gateway().and_then(|g| g.ip.parse::<Ipv4Addr>().ok());
    let probe = async {
        match gateway_ip {
            Some(ip) => upnp.probe(ip).await,
            None => UpnpOutcome::Skipped,
        }
    };
    (facts.upnp, facts.wifi) = tokio::join!(probe, wifi_facts(state, &id));
    // The probe and the Wi-Fi read take time: still the same Home network?
    regate(state, &id)?;

    let findings = evaluate(&facts);
    tracing::info!(
        devices = facts.present().count(),
        findings = findings.len(),
        router = facts.gateway().is_some(),
        upnp_read = matches!(
            facts.upnp,
            UpnpOutcome::NotFound | UpnpOutcome::Found { .. }
        ),
        wifi = facts.wifi.is_some(),
        "security check finished"
    );
    let now = system_clock()();
    write_through(state, |s| s.writer.record_findings(&id, now, findings)).await;
    // The statuses and first-seen times come from the store; the devices are
    // the ones just checked.
    list.devices = facts.devices;
    let record = state
        .reads
        .security_record(&id)
        .await
        .map_err(read_failed)?;
    Ok(view_from(&list, record))
}

pub async fn set_finding_status_impl(
    state: &AppState,
    kind: FindingKind,
    target: String,
    status: FindingStatus,
) -> Result<SecurityView, String> {
    let id = home_network(state)?;
    let record = state
        .reads
        .security_record(&id)
        .await
        .map_err(read_failed)?;
    let was = stored_status(record.as_ref(), kind, &target, |f| {
        f.finding.severity != Severity::Ok
    })
    .ok_or_else(|| CANT_MARK.to_string())?;
    // A new device is approved exactly when its finding is Known. Leaving
    // Known, to Open or Ignored, takes the approval back, or the next check
    // would skip the device for good and the row would vanish with no undo.
    let approval = (kind == FindingKind::UnknownDevice)
        .then_some(status == FindingStatus::Known)
        .filter(|&known| known || was == FindingStatus::Known);

    // The writer may drop a job (a full queue) or fail it, and only logs
    // that, so the reply is built from what the store holds afterwards.
    mark(state, &id, kind, &target, status).await;
    let record = state
        .reads
        .security_record(&id)
        .await
        .map_err(read_failed)?;
    if stored_status(record.as_ref(), kind, &target, |_| true) != Some(status) {
        tracing::warn!(?kind, "a finding mark didn't save");
        return Err(COULDNT_SAVE.to_string());
    }
    // The device after the finding: when the approval doesn't save, the
    // finding goes back to what it was, so the two never disagree silently.
    let approved = match approval {
        Some(known) => set_device_known_impl(state, &target, known)
            .await
            .map(|()| Some(known)),
        None => Ok(None),
    };
    let list = read_devices(state, &id).await;
    let agrees = match (&approved, &list) {
        (Ok(None), _) => true,
        (Ok(Some(known)), Ok(list)) => list
            .devices
            .iter()
            .any(|d| d.mac == target && d.known == *known),
        _ => false,
    };
    if !agrees {
        tracing::warn!("a device approval didn't save; putting its finding back");
        mark(state, &id, kind, &target, was).await;
        let e = approved.err().or_else(|| list.err());
        return Err(e.unwrap_or_else(|| COULDNT_SAVE.to_string()));
    }
    Ok(view_from(&list?, record))
}

/// Queues a finding's status and waits for the writer to take it.
async fn mark(state: &AppState, id: &str, kind: FindingKind, target: &str, status: FindingStatus) {
    write_through(state, |s| {
        s.writer.set_finding_status(id, kind, target, status)
    })
    .await;
}

/// The stored status of finding `(kind, target)`, when it passes `keep`.
fn stored_status(
    record: Option<&SecurityRecord>,
    kind: FindingKind,
    target: &str,
    keep: impl Fn(&StoredFinding) -> bool,
) -> Option<FindingStatus> {
    record?
        .findings
        .iter()
        .find(|f| f.finding.kind == kind && f.finding.target == target)
        .filter(|f| keep(f))
        .map(|f| f.status)
}

pub async fn open_router_page_impl(state: &AppState, opener: &dyn UrlOpener) -> Result<(), String> {
    let id = home_network(state)?;
    let list = read_devices(state, &id).await?;
    // The router the check would judge; a replaced router keeps its stored
    // row, so the first Router row by IP may be the old one. Any stored
    // router only when none is online.
    let router = gateway(&list.devices)
        .or_else(|| list.router())
        .ok_or_else(|| NO_ROUTER.to_string())?;
    let ip: Ipv4Addr = router.ip.parse().map_err(|_| NO_ROUTER.to_string())?;
    let scheme = if router.has_port(443) {
        "https"
    } else {
        "http"
    };
    // The error text may carry the URL, so it is not logged.
    opener.open(&format!("{scheme}://{ip}")).map_err(|_| {
        tracing::warn!("couldn't open the router page");
        COULDNT_OPEN.to_string()
    })
}

#[tauri::command]
pub async fn get_security(state: tauri::State<'_, AppState>) -> Result<SecurityView, String> {
    get_security_impl(&state).await
}

#[tauri::command]
pub async fn get_security_badge(state: tauri::State<'_, AppState>) -> Result<u32, String> {
    get_security_badge_impl(&state).await
}

#[tauri::command]
pub async fn run_security_check(state: tauri::State<'_, AppState>) -> Result<SecurityView, String> {
    run_security_check_impl(&state, &RealUpnp).await
}

#[tauri::command]
pub async fn set_finding_status(
    state: tauri::State<'_, AppState>,
    kind: FindingKind,
    target: String,
    status: FindingStatus,
) -> Result<SecurityView, String> {
    set_finding_status_impl(&state, kind, target, status).await
}

#[tauri::command]
pub async fn open_router_page(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    open_router_page_impl(&state, &RealOpener(app)).await
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use netscope_core::discover::fake::{ip, mac, FakeLan, FakeNames, FakePorts, GW};
    use netscope_core::discover::mac::format_mac;
    use netscope_core::discover::scan::ScanDeps;
    use netscope_core::model::Profile;
    use netscope_core::monitor::IfaceSource;
    use netscope_core::net::iface::{IfaceError, IfaceInfo};
    use netscope_core::security::{Finding, FindingDetail};
    use netscope_core::wifi::FakeWifi;
    use tokio::sync::Notify;

    use super::*;
    use crate::test_support::{home_status, temp_state, HomeIface};
    use crate::wifi::WifiDeps;

    const NET: &str = "net-a";
    const NETWORK_CHANGED: &str =
        "The network changed during the scan, so its results were not saved.";

    struct FakeUpnp {
        asked: Mutex<Vec<Ipv4Addr>>,
        result: UpnpOutcome,
        /// Runs while the probe is "on the network".
        during: Option<Box<dyn Fn() + Send + Sync>>,
        entered: Notify,
        release: Option<Arc<Notify>>,
    }

    impl Default for FakeUpnp {
        /// A router that doesn't answer UPnP discovery.
        fn default() -> Self {
            Self {
                asked: Mutex::default(),
                result: UpnpOutcome::NotFound,
                during: None,
                entered: Notify::new(),
                release: None,
            }
        }
    }

    impl FakeUpnp {
        fn calls(&self) -> usize {
            self.asked.lock().unwrap().len()
        }
    }

    impl UpnpProbe for FakeUpnp {
        fn probe(
            &self,
            gateway: Ipv4Addr,
        ) -> Pin<Box<dyn Future<Output = UpnpOutcome> + Send + '_>> {
            Box::pin(async move {
                self.asked.lock().unwrap().push(gateway);
                self.entered.notify_one();
                if let Some(during) = &self.during {
                    during();
                }
                if let Some(release) = &self.release {
                    release.notified().await;
                }
                self.result.clone()
            })
        }
    }

    #[derive(Default)]
    struct FakeOpener {
        urls: Mutex<Vec<String>>,
    }

    impl UrlOpener for FakeOpener {
        fn open(&self, url: &str) -> Result<(), String> {
            self.urls.lock().unwrap().push(url.to_string());
            Ok(())
        }
    }

    struct Fx {
        dir: tempfile::TempDir,
        state: AppState,
        lan: Arc<FakeLan>,
    }

    /// A home network: the router at .1 with `router_ports` open, an unknown
    /// device at .20 with Telnet open.
    fn fx_with(lan: FakeLan, ports: FakePorts) -> Fx {
        let (dir, state) = temp_state();
        let lan = set_lan(&state, lan, ports);
        state.wifi.set_deps(WifiDeps {
            api: Arc::new(FakeWifi::new()),
            iface: Arc::new(|| None),
        });
        state.set_current_network(Some(NET.into()));
        state.set_network_status(home_status(NET, Profile::Home));
        Fx { dir, state, lan }
    }

    /// What the next device scan finds.
    fn set_lan(state: &AppState, lan: FakeLan, ports: FakePorts) -> Arc<FakeLan> {
        set_lan_via(state, lan, ports, Arc::new(HomeIface))
    }

    /// What the next device scan finds, with this PC's adapter `iface`.
    fn set_lan_via(
        state: &AppState,
        lan: FakeLan,
        ports: FakePorts,
        iface: Arc<dyn IfaceSource>,
    ) -> Arc<FakeLan> {
        let lan = Arc::new(lan);
        let ports = Arc::new(ports);
        let scan_lan = Arc::clone(&lan);
        state.devices.set_deps(Arc::new(move || ScanDeps {
            lan: scan_lan.clone(),
            names: Arc::new(FakeNames::default()),
            ports: ports.clone(),
            iface: iface.clone(),
        }));
        lan
    }

    /// The home adapter after the router was replaced by one at .254.
    struct NewRouterIface;

    impl IfaceSource for NewRouterIface {
        fn current(&self) -> Result<IfaceInfo, IfaceError> {
            let mut info = HomeIface.current()?;
            info.gateway = Some(ip(254));
            Ok(info)
        }
    }

    fn home_fx() -> Fx {
        fx_with(
            FakeLan::default().answer(ip(1), GW).answer(ip(20), mac(20)),
            FakePorts::default().open(ip(1), 80).open(ip(20), 23),
        )
    }

    async fn view_of(f: &Fx) -> SecurityView {
        get_security_impl(&f.state).await.unwrap()
    }

    #[tokio::test]
    async fn a_check_stores_findings_and_returns_the_view() {
        let fx = home_fx();
        let upnp = FakeUpnp::default();
        let v = run_security_check_impl(&fx.state, &upnp).await.unwrap();
        assert!(v.checked_ms.is_some() && !v.stale);
        assert!(v.has_router);
        assert_eq!(v.devices_checked, 2);
        assert_eq!(*upnp.asked.lock().unwrap(), vec![ip(1)]);
        let kinds: Vec<_> = v.findings.iter().map(|f| f.kind).collect();
        assert!(kinds.contains(&FindingKind::UpnpOff));
        assert!(kinds.contains(&FindingKind::PortTelnet));
        assert!(kinds.contains(&FindingKind::AdminHttp));
        let telnet = v
            .findings
            .iter()
            .find(|f| f.kind == FindingKind::PortTelnet)
            .unwrap();
        assert_eq!(telnet.status, FindingStatus::Open);
        assert!(!telnet.title.is_empty() && !telnet.todo.is_empty());
        let row = v.exposure.iter().find(|r| r.ip == "192.168.0.20").unwrap();
        assert_eq!(row.worst, Some(Severity::Review));
        assert_eq!(row.ports.len(), 1);
        // Stored, and the same view comes back on a read.
        assert!(fx.state.reads.security_record(NET).await.unwrap().is_some());
        assert_eq!(view_of(&fx).await, v);
    }

    #[tokio::test]
    async fn the_badge_is_the_open_review_count_and_zero_off_home() {
        let fx = home_fx();
        assert_eq!(
            get_security_badge_impl(&fx.state).await,
            Ok(0),
            "no check yet"
        );
        let v = run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        assert!(v.open_review >= 2, "router admin and Telnet");
        assert_eq!(get_security_badge_impl(&fx.state).await, Ok(v.open_review));
        for profile in [Profile::Unknown, Profile::NotMine] {
            fx.state.set_network_status(home_status(NET, profile));
            assert_eq!(get_security_badge_impl(&fx.state).await, Ok(0));
        }
        fx.state.set_current_network(None);
        assert_eq!(get_security_badge_impl(&fx.state).await, Ok(0));
    }

    #[tokio::test]
    async fn a_second_check_while_one_runs_returns_the_current_view() {
        let fx = home_fx();
        let release = Arc::new(Notify::new());
        let slow = FakeUpnp {
            release: Some(Arc::clone(&release)),
            ..FakeUpnp::default()
        };
        let other = FakeUpnp::default();
        let (first, second) = tokio::join!(run_security_check_impl(&fx.state, &slow), async {
            slow.entered.notified().await;
            let v = run_security_check_impl(&fx.state, &other).await;
            release.notify_one();
            v
        });
        let second = second.unwrap();
        // Nothing stored yet when the second asked: the unchanged view.
        assert_eq!(second.checked_ms, None);
        assert!(second.findings.is_empty());
        assert_eq!(other.calls(), 0);
        assert!(first.unwrap().checked_ms.is_some());
        assert_eq!(slow.calls(), 1);
    }

    #[tokio::test]
    async fn a_network_change_mid_check_stores_nothing() {
        let fx = home_fx();
        let state = &fx.state;
        // As the monitor reports a new network: the id and the status together.
        let cell = Arc::clone(&state.current_network);
        let status_cell = state.network_status_cell();
        let upnp = FakeUpnp {
            during: Some(Box::new(move || {
                *cell.lock().unwrap() = Some("net-b".into());
                *status_cell.lock().unwrap() = Some(home_status("net-b", Profile::Home));
            })),
            ..FakeUpnp::default()
        };
        let r = run_security_check_impl(state, &upnp).await;
        assert_eq!(r, Err(NETWORK_CHANGED.to_string()));
        for id in [NET, "net-b"] {
            assert!(state.reads.security_record(id).await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn a_network_that_is_not_home_is_refused() {
        let fx = home_fx();
        let upnp = FakeUpnp::default();
        for profile in [Profile::Unknown, Profile::NotMine] {
            fx.state.set_network_status(home_status(NET, profile));
            assert_eq!(
                get_security_impl(&fx.state).await,
                Err("Security checks run on networks you've marked as home.".to_string())
            );
            assert_eq!(
                run_security_check_impl(&fx.state, &upnp).await,
                Err(crate::devices::SCANNING_OFF.to_string())
            );
            assert_eq!(
                open_router_page_impl(&fx.state, &FakeOpener::default()).await,
                Err(SECURITY_NOT_HOME.to_string())
            );
        }
        assert_eq!(upnp.calls(), 0);
        assert_eq!(fx.lan.resolve_calls(), 0);
    }

    #[tokio::test]
    async fn no_router_means_no_probe_and_has_router_false() {
        let fx = fx_with(
            FakeLan::default().answer(ip(20), mac(20)),
            FakePorts::default(),
        );
        let upnp = FakeUpnp::default();
        let v = run_security_check_impl(&fx.state, &upnp).await.unwrap();
        assert!(!v.has_router);
        assert_eq!(upnp.calls(), 0);
        assert!(v
            .findings
            .iter()
            .all(|f| !matches!(f.kind, FindingKind::UpnpOff | FindingKind::UpnpOn)));
    }

    #[tokio::test]
    async fn an_offline_router_is_not_probed_or_judged_but_its_page_still_opens() {
        let fx = home_fx();
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        // The router is gone by the next check; its stored row still says port 80.
        set_lan(
            &fx.state,
            FakeLan::default().answer(ip(20), mac(20)),
            FakePorts::default().open(ip(20), 23),
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let upnp = FakeUpnp::default();
        let v = run_security_check_impl(&fx.state, &upnp).await.unwrap();
        let list = fx.state.reads.devices(NET, system_clock()()).await.unwrap();
        assert!(list.router().is_some_and(|r| !r.online));
        assert!(upnp.asked.lock().unwrap().is_empty());
        assert!(!v.has_router);
        assert_eq!(v.devices_checked, 1);
        assert!(v.findings.iter().all(|f| !matches!(
            f.kind,
            FindingKind::UpnpOff
                | FindingKind::UpnpOn
                | FindingKind::AdminHttp
                | FindingKind::AdminHttps
        )));
        // Still the router, so not a new device.
        let router = format_mac(GW);
        assert!(v.findings.iter().all(|f| f.target != router));
        assert!(v.findings.iter().any(|f| f.kind == FindingKind::PortTelnet));
        let opener = FakeOpener::default();
        open_router_page_impl(&fx.state, &opener).await.unwrap();
        assert_eq!(*opener.urls.lock().unwrap(), vec!["http://192.168.0.1"]);
    }

    #[tokio::test]
    async fn a_failed_probe_makes_no_claim_about_upnp() {
        let fx = home_fx();
        let upnp = FakeUpnp {
            result: UpnpOutcome::Failed,
            ..FakeUpnp::default()
        };
        let v = run_security_check_impl(&fx.state, &upnp).await.unwrap();
        assert_eq!(upnp.calls(), 1);
        assert!(v.checked_ms.is_some());
        assert!(v
            .findings
            .iter()
            .all(|f| !matches!(f.kind, FindingKind::UpnpOff | FindingKind::UpnpOn)));
        assert!(v.findings.iter().any(|f| f.kind == FindingKind::PortTelnet));
    }

    #[tokio::test]
    async fn an_offline_device_is_not_judged_counted_or_listed() {
        let fx = home_fx();
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        // .20 is gone by the next check; its stored row still says Telnet.
        set_lan(
            &fx.state,
            FakeLan::default().answer(ip(1), GW),
            FakePorts::default().open(ip(1), 80),
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let v = run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        let gone = format_mac(mac(20));
        let list = fx.state.reads.devices(NET, system_clock()()).await.unwrap();
        let row = list.devices.iter().find(|d| d.mac == gone).unwrap();
        assert!(!row.online && row.ports.iter().any(|p| p.port == 23));
        assert!(v.findings.iter().all(|f| f.kind != FindingKind::PortTelnet));
        assert!(v.findings.iter().any(|f| f.kind == FindingKind::PortsOk));
        assert_eq!(v.devices_checked, 1);
        assert!(v.exposure.iter().all(|r| r.mac != gone));
        // Still a device the owner hasn't approved.
        assert!(v
            .findings
            .iter()
            .any(|f| f.kind == FindingKind::UnknownDevice && f.target == gone));
    }

    #[tokio::test]
    async fn wifi_checked_follows_whether_the_wifi_was_read() {
        use netscope_core::wifi::{test_bss, CurrentLink};
        let fx = home_fx();
        let v = run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        assert!(!v.wifi_checked);
        assert!(v
            .findings
            .iter()
            .all(|f| !matches!(f.kind, FindingKind::WpsOn | FindingKind::WpsOff)));
        // Now the radio reports a current SSID and a stored scan saw it.
        let link = CurrentLink {
            ssid: Some("Home".into()),
            bssid: Some("AA:BB:CC:00:00:01".into()),
            rssi_dbm: -50,
            link_mbps: Some(300),
            channel: Some(6),
            band: None,
        };
        fx.state.wifi.set_deps(WifiDeps {
            api: Arc::new(FakeWifi::new().current(Ok(link))),
            iface: Arc::new(|| None),
        });
        fx.state
            .writer
            .wifi_job(netscope_core::store::WifiJob::RecordScan {
                network_id: NET.into(),
                run: netscope_core::store::ScanRun {
                    ts_ms: system_clock()(),
                    duration_ms: 10,
                    your_ssid: Some("Home".into()),
                    your_bssid: None,
                },
                bss: vec![test_bss(Some("Home"), "AA:BB:CC:00:00:01", 6, -50)],
            });
        fx.state.writer.flush();
        let v = run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        assert!(v.wifi_checked);
        assert!(v
            .findings
            .iter()
            .any(|f| matches!(f.kind, FindingKind::WpsOn | FindingKind::WpsOff)));
    }

    #[tokio::test]
    async fn stale_after_an_hour() {
        let fx = home_fx();
        assert!(view_of(&fx).await.stale, "no check yet");
        let now = system_clock()();
        for (age_ms, stale) in [(3_599_000, false), (3_601_000, true)] {
            fx.state
                .writer
                .record_findings(NET, now - age_ms, Vec::new());
            fx.state.writer.flush();
            let v = view_of(&fx).await;
            assert_eq!(v.checked_ms, Some(now - age_ms));
            assert_eq!(v.stale, stale, "age {age_ms}");
        }
    }

    #[tokio::test]
    async fn marking_an_unknown_device_known_marks_the_device() {
        let fx = home_fx();
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        let target = format_mac(mac(20));
        let v = set_finding_status_impl(
            &fx.state,
            FindingKind::UnknownDevice,
            target.clone(),
            FindingStatus::Known,
        )
        .await
        .unwrap();
        let f = v
            .findings
            .iter()
            .find(|f| f.kind == FindingKind::UnknownDevice && f.target == target)
            .unwrap();
        assert_eq!(f.status, FindingStatus::Known);
        let list = fx.state.reads.devices(NET, system_clock()()).await.unwrap();
        assert!(list.devices.iter().find(|d| d.mac == target).unwrap().known);
    }

    #[tokio::test]
    async fn known_then_ignored_takes_the_approval_back_and_the_row_stays_ignored() {
        let fx = home_fx();
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        let dev = format_mac(mac(20));
        let set = |status| {
            set_finding_status_impl(&fx.state, FindingKind::UnknownDevice, dev.clone(), status)
        };
        let device_known = || async {
            let list = fx.state.reads.devices(NET, system_clock()()).await.unwrap();
            list.devices.iter().find(|d| d.mac == dev).unwrap().known
        };
        let status_of = |v: &SecurityView| {
            v.findings
                .iter()
                .find(|f| f.kind == FindingKind::UnknownDevice && f.target == dev)
                .map(|f| f.status)
        };
        set(FindingStatus::Known).await.unwrap();
        assert!(device_known().await);
        let v = set(FindingStatus::Ignored).await.unwrap();
        assert_eq!(status_of(&v), Some(FindingStatus::Ignored));
        assert!(!device_known().await, "Ignored is not approved");
        // The next check still lists the device, as Ignored: it didn't vanish.
        let v = run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        assert_eq!(status_of(&v), Some(FindingStatus::Ignored));
    }

    /// Every later write to `column` of `table` fails, as a failed writer
    /// job does; a job dropped from a full queue leaves the store the same.
    fn break_writes(fx: &Fx, table: &str, column: &str) {
        let c = rusqlite::Connection::open(fx.dir.path().join("netscope.db")).unwrap();
        c.execute_batch(&format!(
            "CREATE TRIGGER broken_{table} BEFORE UPDATE OF {column} ON {table} \
             BEGIN SELECT RAISE(ABORT, 'injected'); END;"
        ))
        .unwrap();
    }

    const COULDNT_SAVE_MARK: &str = "Couldn't save that. Try again.";

    #[tokio::test]
    async fn a_mark_that_did_not_save_is_an_error_not_the_new_status() {
        let fx = home_fx();
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        let dev = format_mac(mac(20));
        break_writes(&fx, "findings", "status");
        for (kind, status) in [
            (FindingKind::PortTelnet, FindingStatus::Ignored),
            (FindingKind::UnknownDevice, FindingStatus::Known),
        ] {
            assert_eq!(
                set_finding_status_impl(&fx.state, kind, dev.clone(), status).await,
                Err(COULDNT_SAVE_MARK.to_string()),
                "{kind:?}"
            );
        }
        let v = view_of(&fx).await;
        assert!(v
            .findings
            .iter()
            .filter(|f| f.target == dev)
            .all(|f| f.status == FindingStatus::Open));
        // The finding didn't save, so the device wasn't approved either.
        let list = fx.state.reads.devices(NET, system_clock()()).await.unwrap();
        assert!(!list.devices.iter().find(|d| d.mac == dev).unwrap().known);
    }

    #[tokio::test]
    async fn a_device_approval_that_did_not_save_leaves_the_finding_as_it_was() {
        let fx = home_fx();
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        let dev = format_mac(mac(20));
        break_writes(&fx, "devices", "known");
        assert_eq!(
            set_finding_status_impl(
                &fx.state,
                FindingKind::UnknownDevice,
                dev.clone(),
                FindingStatus::Known
            )
            .await,
            Err(COULDNT_SAVE_MARK.to_string())
        );
        // Not Known on a device that isn't approved: the two still agree.
        let v = view_of(&fx).await;
        let f = v
            .findings
            .iter()
            .find(|f| f.kind == FindingKind::UnknownDevice && f.target == dev)
            .unwrap();
        assert_eq!(f.status, FindingStatus::Open);
        let list = fx.state.reads.devices(NET, system_clock()()).await.unwrap();
        assert!(!list.devices.iter().find(|d| d.mac == dev).unwrap().known);
    }

    #[tokio::test]
    async fn ok_findings_cannot_be_marked() {
        let fx = home_fx();
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        for status in [FindingStatus::Known, FindingStatus::Ignored] {
            assert_eq!(
                set_finding_status_impl(&fx.state, FindingKind::UpnpOff, "router".into(), status)
                    .await,
                Err("This finding can't be marked.".to_string())
            );
        }
        let v = view_of(&fx).await;
        let f = v.findings.iter().find(|f| f.kind == FindingKind::UpnpOff);
        assert_eq!(f.unwrap().status, FindingStatus::Open);
    }

    #[tokio::test]
    async fn statuses_fit_the_finding() {
        let fx = home_fx();
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        let dev = format_mac(mac(20));
        let set = |kind, status| set_finding_status_impl(&fx.state, kind, dev.clone(), status);
        let status_of = |v: &SecurityView, kind| {
            v.findings
                .iter()
                .find(|f| f.kind == kind && f.target == dev)
                .map(|f| f.status)
        };
        let device_known = || async {
            let list = fx.state.reads.devices(NET, system_clock()()).await.unwrap();
            list.devices.iter().find(|d| d.mac == dev).unwrap().known
        };
        let (port, unknown) = (FindingKind::PortTelnet, FindingKind::UnknownDevice);

        // Known or Ignored on a port finding marks the finding only, not the device.
        for status in [FindingStatus::Known, FindingStatus::Ignored] {
            let v = set(port, status).await.unwrap();
            assert_eq!(status_of(&v, port), Some(status));
            assert!(!device_known().await, "{status:?}");
        }
        // A mark can be undone.
        let v = set(port, FindingStatus::Open).await.unwrap();
        assert_eq!(status_of(&v, port), Some(FindingStatus::Open));

        // Ignoring a new device, and undoing that, leaves the device alone.
        set(unknown, FindingStatus::Ignored).await.unwrap();
        set(unknown, FindingStatus::Open).await.unwrap();
        assert!(!device_known().await);
        // Known on a new device approves the device too...
        let v = set(unknown, FindingStatus::Known).await.unwrap();
        assert_eq!(status_of(&v, unknown), Some(FindingStatus::Known));
        assert!(device_known().await);
        // ...and undoing it takes the approval back, so the next check still asks.
        let v = set(unknown, FindingStatus::Open).await.unwrap();
        assert_eq!(status_of(&v, unknown), Some(FindingStatus::Open));
        assert!(!device_known().await);
        let v = run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        assert_eq!(status_of(&v, unknown), Some(FindingStatus::Open));

        // Ok rows take no status at all, re-opening included.
        let cant = Err("This finding can't be marked.".to_string());
        assert_eq!(
            set_finding_status_impl(
                &fx.state,
                FindingKind::UpnpOff,
                "router".into(),
                FindingStatus::Open
            )
            .await,
            cant
        );
        // Neither does a finding the last check didn't make.
        for (kind, target) in [
            (FindingKind::PortSmb, dev.clone()),
            (unknown, "AA:BB:CC:DD:EE:FF".to_string()),
        ] {
            assert_eq!(
                set_finding_status_impl(&fx.state, kind, target, FindingStatus::Known).await,
                cant
            );
        }
        assert!(!device_known().await);
    }

    #[tokio::test]
    async fn open_router_page_prefers_https_and_takes_no_url() {
        let both = fx_with(
            FakeLan::default().answer(ip(1), GW),
            FakePorts::default().open(ip(1), 80).open(ip(1), 443),
        );
        let http_only = fx_with(
            FakeLan::default().answer(ip(1), GW),
            FakePorts::default().open(ip(1), 80),
        );
        let none = fx_with(
            FakeLan::default().answer(ip(20), mac(20)),
            FakePorts::default(),
        );
        for fx in [&both, &http_only, &none] {
            run_security_check_impl(&fx.state, &FakeUpnp::default())
                .await
                .unwrap();
        }
        let opener = FakeOpener::default();
        open_router_page_impl(&both.state, &opener).await.unwrap();
        open_router_page_impl(&http_only.state, &opener)
            .await
            .unwrap();
        assert_eq!(
            *opener.urls.lock().unwrap(),
            vec!["https://192.168.0.1", "http://192.168.0.1"]
        );
        assert_eq!(
            open_router_page_impl(&none.state, &opener).await,
            Err("Couldn't find your router in the scan.".to_string())
        );
        assert_eq!(opener.urls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn open_router_page_opens_the_online_router_not_a_replaced_one() {
        let fx = home_fx();
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        // The router at .1 was replaced by one at .254; the old row stays,
        // offline, and sorts first.
        set_lan_via(
            &fx.state,
            FakeLan::default()
                .answer(ip(254), mac(254))
                .answer(ip(20), mac(20)),
            FakePorts::default().open(ip(254), 80),
            Arc::new(NewRouterIface),
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        let list = fx.state.reads.devices(NET, system_clock()()).await.unwrap();
        assert!(list
            .router()
            .is_some_and(|r| r.ip == "192.168.0.1" && !r.online));
        let opener = FakeOpener::default();
        open_router_page_impl(&fx.state, &opener).await.unwrap();
        assert_eq!(*opener.urls.lock().unwrap(), vec!["http://192.168.0.254"]);
    }

    #[tokio::test]
    async fn open_review_counts_only_open_review_findings() {
        let fx = home_fx();
        let v = run_security_check_impl(&fx.state, &FakeUpnp::default())
            .await
            .unwrap();
        let reviews: Vec<_> = v
            .findings
            .iter()
            .filter(|f| f.severity == Severity::Review)
            .collect();
        assert!(reviews.len() >= 2, "router admin and Telnet");
        assert!(v.findings.iter().any(|f| f.severity != Severity::Review));
        assert_eq!(v.open_review as usize, reviews.len());
        let first = reviews[0];
        let v = set_finding_status_impl(
            &fx.state,
            first.kind,
            first.target.clone(),
            FindingStatus::Ignored,
        )
        .await
        .unwrap();
        assert_eq!(v.open_review as usize, reviews.len() - 1);
        // The reply is what a fresh read gives.
        assert_eq!(view_of(&fx).await, v);
    }

    #[test]
    fn findings_keep_the_detail_the_view_needs() {
        // The view reads the device off the finding: a grouped finding lists its MACs.
        let f = Finding {
            kind: FindingKind::PrivateDevices,
            target: "private".into(),
            severity: Severity::Info,
            detail: FindingDetail {
                macs: vec!["AA:BB:CC:DD:EE:FF".into()],
                ..FindingDetail::default()
            },
        };
        let s = StoredFinding {
            finding: f,
            status: FindingStatus::Open,
            first_seen_ms: 0,
        };
        assert!(is_about(&s, "AA:BB:CC:DD:EE:FF"));
        assert!(!is_about(&s, "AA:BB:CC:DD:EE:00"));
    }
}
