//! The Wi-Fi service: the view the Wi-Fi screen reads, single-flight scans
//! and the link to Windows' Location settings.
//!
//! Logs carry counts, durations and error codes only, never an SSID or BSSID.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use netscope_core::discover::ScanError;
use netscope_core::monitor::system_clock;
use netscope_core::net::iface::{current_iface, IfaceInfo};
use netscope_core::net::link::WifiUnavailable;
use netscope_core::store::{ScanRun, StoreWriter, StoredScan, WifiEvent, WifiJob};
use netscope_core::wifi::{
    analyze, open_location_settings as open_windows_location, signal_quality, BandView, Bss,
    CurrentLink, LocationState, NetworkGroup, SignalQuality, WifiApi, WinWifi, Yours, SCAN_WAIT,
};
use serde::Serialize;
use specta::Type;

use crate::single_flight::SingleFlight;
use crate::state::{lock, AppState};

const COULDNT_READ_WIFI: &str = "Couldn't read Wi-Fi.";
const COULDNT_SCAN: &str = "Couldn't scan. Try again.";
const COULDNT_OPEN_SETTINGS: &str = "Couldn't open Windows settings. Open Settings \u{203A} Privacy & security \u{203A} Location yourself.";

/// What the service reads: the radio and the default interface.
#[derive(Clone)]
pub struct WifiDeps {
    pub api: Arc<dyn WifiApi>,
    pub iface: Arc<dyn Fn() -> Option<IfaceInfo> + Send + Sync>,
}

pub fn real_wifi_deps() -> WifiDeps {
    WifiDeps {
        api: Arc::new(WinWifi),
        iface: Arc::new(|| current_iface().ok()),
    }
}

pub struct WifiService {
    deps: Mutex<WifiDeps>,
    /// The scan in flight, keyed by network id (or `""` with no network).
    scan: SingleFlight<String>,
    /// The scan taken with no network: shown, never stored.
    unstored: Arc<Mutex<Option<StoredScan>>>,
}

impl WifiService {
    pub fn new(deps: WifiDeps) -> Self {
        Self {
            deps: Mutex::new(deps),
            scan: SingleFlight::new(COULDNT_SCAN, "wifi scan task failed"),
            unstored: Arc::default(),
        }
    }

    /// Replaces the radio and interface sources (tests).
    pub fn set_deps(&self, deps: WifiDeps) {
        *lock(&self.deps) = deps;
    }

    pub(crate) fn deps(&self) -> WifiDeps {
        lock(&self.deps).clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct ScanSummary {
    pub ts_ms: i64,
    pub duration_ms: u32,
    pub networks: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct WifiView {
    pub link: Option<CurrentLink>,
    pub unavailable: Option<WifiUnavailable>,
    pub quality: Option<SignalQuality>,
    pub location: LocationState,
    /// The current interface exists and is neither Wi-Fi nor a VPN.
    pub wired: bool,
    /// The current interface's address; `None` when it is a VPN.
    pub address: Option<String>,
    pub scan: Option<ScanSummary>,
    pub networks: Vec<NetworkGroup>,
    pub bands: Vec<BandView>,
    pub events: Vec<WifiEvent>,
}

/// "192.168.0.245/24 via 192.168.0.1", or without " via ..." with no gateway.
fn address_text(i: &IfaceInfo) -> String {
    match i.gateway {
        Some(gw) => format!("{}/{} via {gw}", i.ipv4, i.prefix_len),
        None => format!("{}/{}", i.ipv4, i.prefix_len),
    }
}

fn read_failed(what: &str, e: impl std::fmt::Display) -> String {
    tracing::warn!(error = %e, "{what}");
    COULDNT_READ_WIFI.to_string()
}

async fn build_view(state: &AppState) -> Result<WifiView, String> {
    let deps = state.wifi.deps();
    let (current, location, iface) = tokio::task::spawn_blocking(move || {
        let current = deps.api.current();
        let location = match deps.api.bss_list(false, std::time::Duration::ZERO) {
            Ok(_) => LocationState::On,
            Err(WifiUnavailable::LocationOff) => LocationState::Off,
            Err(_) => LocationState::Unknown,
        };
        (current, location, (deps.iface)())
    })
    .await
    .map_err(|e| read_failed("wifi read task failed", e))?;

    let (link, unavailable) = match current {
        Ok(l) => (Some(l), None),
        Err(e) => (None, Some(e)),
    };

    let network_id = state.current_network();
    let (stored, events) = match &network_id {
        Some(id) => {
            // A scan taken with no network belongs to that spell only.
            *lock(&state.wifi.unstored) = None;
            let stored = state
                .reads
                .latest_wifi_scan(id)
                .await
                .map_err(|e| read_failed("wifi scan read failed", e))?;
            let events = state
                .reads
                .wifi_events(id, system_clock()())
                .await
                .map_err(|e| read_failed("wifi events read failed", e))?;
            (stored, events)
        }
        None => (lock(&state.wifi.unstored).clone(), Vec::new()),
    };

    let (scan, networks, bands) = match stored {
        Some(StoredScan { run, bss }) => {
            let yours = Yours {
                ssid: run.your_ssid,
                bssid: run.your_bssid,
            };
            let a = analyze(&bss, &yours, link.as_ref().and_then(|l| l.band));
            let summary = ScanSummary {
                ts_ms: run.ts_ms,
                duration_ms: run.duration_ms,
                networks: u32::try_from(a.networks.len()).unwrap_or(u32::MAX),
            };
            (Some(summary), a.networks, a.bands)
        }
        None => (None, Vec::new(), Vec::new()),
    };

    Ok(WifiView {
        quality: link.as_ref().map(|l| signal_quality(l.rssi_dbm)),
        link,
        unavailable,
        location,
        // A full-tunnel VPN is the default route, not a cable: neither wired
        // nor the Wi-Fi address.
        wired: iface.as_ref().is_some_and(|i| !i.is_wifi && !i.is_vpn),
        address: iface.as_ref().filter(|i| !i.is_vpn).map(address_text),
        scan,
        networks,
        bands,
        events,
    })
}

/// Everything the scan job needs once it runs on its own task.
struct ScanJob {
    deps: WifiDeps,
    writer: Arc<StoreWriter>,
    current: Arc<Mutex<Option<String>>>,
    unstored: Arc<Mutex<Option<StoredScan>>>,
    started_on: Option<String>,
}

impl ScanJob {
    async fn run(self) -> Result<(), String> {
        let ScanJob {
            deps,
            writer,
            current,
            unstored,
            started_on,
        } = self;
        let ts_ms = system_clock()();
        let scanned = tokio::task::spawn_blocking(move || {
            let t = Instant::now();
            let list = deps.api.bss_list(true, SCAN_WAIT);
            let duration_ms = u32::try_from(t.elapsed().as_millis()).unwrap_or(u32::MAX);
            // Read right after the scan: which rows are this PC's.
            let link = list.is_ok().then(|| deps.api.current().ok()).flatten();
            (list, duration_ms, link)
        })
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "wifi scan task failed");
            COULDNT_SCAN.to_string()
        })?;
        let (list, duration_ms, link) = scanned;
        let bss: Vec<Bss> = match list {
            Ok(bss) => bss,
            // The view shows the reason; that is not an error.
            Err(e) => {
                tracing::info!(reason = ?e, "wifi scan unavailable");
                return Ok(());
            }
        };
        if *lock(&current) != started_on {
            return Err(ScanError::NetworkChanged.to_string());
        }
        tracing::info!(networks = bss.len(), duration_ms, "wifi scan finished");
        let run = ScanRun {
            ts_ms,
            duration_ms,
            your_ssid: link.as_ref().and_then(|l| l.ssid.clone()),
            your_bssid: link.and_then(|l| l.bssid),
        };
        match started_on {
            Some(network_id) => {
                writer.wifi_job(WifiJob::RecordScan {
                    network_id,
                    run,
                    bss,
                });
                let w = Arc::clone(&writer);
                tokio::task::spawn_blocking(move || w.flush())
                    .await
                    .map_err(|e| {
                        tracing::warn!(error = %e, "store flush task failed");
                        COULDNT_SCAN.to_string()
                    })?;
            }
            None => *lock(&unstored) = Some(StoredScan { run, bss }),
        }
        Ok(())
    }
}

pub async fn get_wifi_impl(state: &AppState) -> Result<WifiView, String> {
    build_view(state).await
}

pub async fn scan_wifi_impl(state: &AppState) -> Result<WifiView, String> {
    let started_on = state.current_network();
    let job = ScanJob {
        deps: state.wifi.deps(),
        writer: Arc::clone(&state.writer),
        current: Arc::clone(&state.current_network),
        unstored: Arc::clone(&state.wifi.unstored),
        started_on: started_on.clone(),
    };
    let key = started_on.unwrap_or_default();
    state.wifi.scan.run_keyed(key, || job.run()).await?;
    build_view(state).await
}

pub fn open_location_settings_impl() -> Result<(), String> {
    open_windows_location().map_err(|e| {
        tracing::warn!(
            call = e.call,
            code = e.code,
            "cannot open Location settings"
        );
        COULDNT_OPEN_SETTINGS.to_string()
    })
}

#[tauri::command]
pub async fn get_wifi(state: tauri::State<'_, AppState>) -> Result<WifiView, String> {
    get_wifi_impl(&state).await
}

#[tauri::command]
pub async fn scan_wifi(state: tauri::State<'_, AppState>) -> Result<WifiView, String> {
    scan_wifi_impl(&state).await
}

#[tauri::command]
pub fn open_location_settings() -> Result<(), String> {
    open_location_settings_impl()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use netscope_core::net::iface::IfaceInfo;
    use netscope_core::net::link::WifiUnavailable;
    use netscope_core::store::{open_store, ReadPool, WifiEvent};
    use netscope_core::wifi::{
        test_bss, Band, CurrentLink, FakeWifi, LocationState, SignalQuality,
    };

    use super::*;
    use crate::state::AppState;

    const NET: &str = "net-a";
    const CHANGED: &str = "The network changed during the scan, so its results were not saved.";

    fn iface(is_wifi: bool, gateway: bool) -> IfaceInfo {
        IfaceInfo {
            adapter: "Wi-Fi".into(),
            is_wifi,
            is_vpn: false,
            ipv4: [192, 168, 0, 245].into(),
            prefix_len: 24,
            gateway: gateway.then(|| [192, 168, 0, 1].into()),
            gateway_mac: None,
            dns_servers: vec![],
            ssid: None,
        }
    }

    fn link(rssi: i32) -> CurrentLink {
        CurrentLink {
            ssid: Some("Home".into()),
            bssid: Some("AA:BB:CC:00:00:01".into()),
            rssi_dbm: rssi,
            link_mbps: Some(300),
            channel: Some(6),
            band: Some(Band::Ghz24),
        }
    }

    fn neighbours() -> Vec<netscope_core::wifi::Bss> {
        vec![
            test_bss(Some("Home"), "AA:BB:CC:00:00:01", 6, -60),
            test_bss(Some("Cafe"), "AA:BB:CC:00:00:02", 6, -70),
            test_bss(None, "AA:BB:CC:00:00:03", 11, -80),
        ]
    }

    struct Fx {
        _dir: tempfile::TempDir,
        state: AppState,
        wifi: Arc<FakeWifi>,
    }

    fn deps(wifi: &Arc<FakeWifi>, info: Option<IfaceInfo>) -> WifiDeps {
        WifiDeps {
            api: wifi.clone(),
            iface: Arc::new(move || info.clone()),
        }
    }

    fn fixture(wifi: FakeWifi) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("netscope.db");
        let (writer, _) = open_store(&path, 0).unwrap();
        let reads = ReadPool::open(&path).unwrap();
        let state = AppState::new(reads, Arc::new(writer));
        let wifi = Arc::new(wifi);
        state.wifi.set_deps(deps(&wifi, Some(iface(true, true))));
        state.set_current_network(Some(NET.into()));
        Fx {
            _dir: dir,
            state,
            wifi,
        }
    }

    fn home() -> FakeWifi {
        FakeWifi::new()
            .current(Ok(link(-60)))
            .networks(neighbours())
    }

    #[tokio::test]
    async fn get_wifi_reads_the_link_without_scanning() {
        let fx = fixture(home());
        let v = get_wifi_impl(&fx.state).await.unwrap();
        assert_eq!(fx.wifi.scan_calls(), 0);
        assert_eq!(v.quality, Some(SignalQuality::Good));
        assert_eq!(v.link.as_ref().unwrap().rssi_dbm, -60);
        assert_eq!(v.location, LocationState::On);
        assert!(!v.wired);
        assert_eq!(
            v.address.as_deref(),
            Some("192.168.0.245/24 via 192.168.0.1")
        );
        assert!(v.scan.is_none());
        assert!(v.networks.is_empty());
    }

    #[tokio::test]
    async fn scan_stores_results_and_the_view_shows_them() {
        let fx = fixture(home());
        let v = scan_wifi_impl(&fx.state).await.unwrap();
        assert_eq!(fx.wifi.scan_calls(), 1);
        assert_eq!(v.networks.len(), 3);
        assert!(v.networks[0].yours);
        let s = v.scan.as_ref().unwrap();
        assert_eq!(s.networks, 3);
        assert!(v
            .events
            .iter()
            .any(|e| matches!(e, WifiEvent::ScanComplete { networks: 3, .. })));
        // The stored scan is what a later get_wifi shows.
        let again = get_wifi_impl(&fx.state).await.unwrap();
        assert_eq!(again.networks, v.networks);
        assert_eq!(again.scan, v.scan);
    }

    #[tokio::test]
    async fn location_off_is_a_view_state_not_an_error() {
        let fx = fixture(home().location_off());
        let v = scan_wifi_impl(&fx.state).await.unwrap();
        assert_eq!(v.location, LocationState::Off);
        assert!(v.scan.is_none());
        assert!(fx
            .state
            .reads
            .latest_wifi_scan(NET)
            .await
            .unwrap()
            .is_none());
        // The current link still shows without Location.
        assert_eq!(v.link.unwrap().rssi_dbm, -60);
    }

    #[tokio::test]
    async fn location_off_view_still_shows_the_last_scan() {
        let fx = fixture(home());
        scan_wifi_impl(&fx.state).await.unwrap();
        fx.wifi.set_location_on(false);
        // Windows hides the SSID and BSSID with Location off, so "yours" can
        // only come from the stored run.
        fx.wifi.set_current(Ok(CurrentLink {
            ssid: None,
            bssid: None,
            ..link(-60)
        }));
        let v = get_wifi_impl(&fx.state).await.unwrap();
        assert_eq!(v.location, LocationState::Off);
        assert!(v.scan.is_some());
        assert_eq!(v.networks.len(), 3);
        let mine = v.networks.iter().find(|n| n.yours).unwrap();
        assert_eq!(mine.name.as_deref(), Some("Home"));
    }

    #[tokio::test]
    async fn two_scans_at_once_share_one_radio_scan() {
        let fx = fixture(home().scan_delay(Duration::from_millis(200)));
        let (a, b) = tokio::join!(scan_wifi_impl(&fx.state), scan_wifi_impl(&fx.state));
        assert_eq!(fx.wifi.scan_calls(), 1);
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a, b);
        assert_eq!(a.networks.len(), 3);
    }

    #[tokio::test]
    async fn scan_results_are_dropped_if_the_network_changed() {
        let fx = fixture(home().scan_delay(Duration::from_millis(200)));
        let (r, ()) = tokio::join!(scan_wifi_impl(&fx.state), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            fx.state.set_current_network(Some("net-b".into()));
        });
        assert_eq!(r, Err(CHANGED.to_string()));
        for id in [NET, "net-b"] {
            assert!(fx.state.reads.latest_wifi_scan(id).await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn a_scan_on_another_network_waits_instead_of_joining() {
        let fx = fixture(home().scan_delay(Duration::from_millis(200)));
        let (first, second) = tokio::join!(scan_wifi_impl(&fx.state), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            fx.state.set_current_network(Some("net-b".into()));
            scan_wifi_impl(&fx.state).await
        });
        assert_eq!(first, Err(CHANGED.to_string()));
        assert!(second.is_ok());
        assert_eq!(fx.wifi.scan_calls(), 2);
        assert!(fx
            .state
            .reads
            .latest_wifi_scan("net-b")
            .await
            .unwrap()
            .is_some());
        assert!(fx
            .state
            .reads
            .latest_wifi_scan(NET)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn scan_without_a_network_is_shown_but_not_stored() {
        let fx = fixture(home());
        fx.state.set_current_network(None);
        let v = scan_wifi_impl(&fx.state).await.unwrap();
        assert_eq!(v.networks.len(), 3);
        assert!(v.scan.is_some());
        let again = get_wifi_impl(&fx.state).await.unwrap();
        assert_eq!(again.networks, v.networks);
        assert!(fx
            .state
            .reads
            .latest_wifi_scan(NET)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn an_unstored_scan_is_dropped_once_a_network_is_seen() {
        let fx = fixture(home());
        fx.state.set_current_network(None);
        let v = scan_wifi_impl(&fx.state).await.unwrap();
        assert!(v.scan.is_some());
        fx.state.set_current_network(Some(NET.into()));
        get_wifi_impl(&fx.state).await.unwrap();
        fx.state.set_current_network(None);
        let again = get_wifi_impl(&fx.state).await.unwrap();
        assert!(again.scan.is_none());
        assert!(again.networks.is_empty());
    }

    #[tokio::test]
    async fn wired_pc_with_wifi_adapter_off_is_wired_and_not_connected() {
        let fx = fixture(FakeWifi::new().current(Err(WifiUnavailable::NotConnected)));
        fx.state
            .wifi
            .set_deps(deps(&fx.wifi, Some(iface(false, true))));
        let v = get_wifi_impl(&fx.state).await.unwrap();
        assert!(v.wired);
        assert_eq!(v.unavailable, Some(WifiUnavailable::NotConnected));
        assert!(v.link.is_none());
        assert!(v.quality.is_none());
    }

    #[tokio::test]
    async fn wifi_behind_a_full_tunnel_vpn_is_not_wired() {
        let fx = fixture(home());
        let tunnel = IfaceInfo {
            adapter: "WireGuard Tunnel".into(),
            is_vpn: true,
            ..iface(false, false)
        };
        fx.state.wifi.set_deps(deps(&fx.wifi, Some(tunnel)));
        let v = get_wifi_impl(&fx.state).await.unwrap();
        assert!(!v.wired);
        assert!(v.address.is_none());
        assert_eq!(v.link.unwrap().rssi_dbm, -60);
    }

    #[tokio::test]
    async fn no_adapter_and_service_stopped_are_reported() {
        let fx = fixture(FakeWifi::new());
        fx.state.wifi.set_deps(deps(&fx.wifi, None));
        for reason in [WifiUnavailable::NoAdapter, WifiUnavailable::ServiceStopped] {
            fx.wifi.set_current(Err(reason));
            let v = get_wifi_impl(&fx.state).await.unwrap();
            assert_eq!(v.unavailable, Some(reason));
            assert!(!v.wired);
            assert!(v.address.is_none());
        }
    }

    #[test]
    fn address_text_with_and_without_gateway() {
        assert_eq!(
            address_text(&iface(true, true)),
            "192.168.0.245/24 via 192.168.0.1"
        );
        assert_eq!(address_text(&iface(true, false)), "192.168.0.245/24");
    }
}
