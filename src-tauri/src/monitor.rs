//! Builds the production monitor: real probers, one long-lived network
//! watcher and the dependency factory the supervisor calls on every restart.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use netscope_core::diagnose::live::LiveConfig;
use netscope_core::monitor::{
    spawn_supervised, system_clock, MonitorConfig, MonitorDeps, MonitorEvent, SupervisorHandle,
    SystemIface,
};
use netscope_core::net::link::WinLinkReader;
use netscope_core::net::watch::NetWatcher;
use netscope_core::probe::win::WinProber;
use netscope_core::probe::Prober;
use netscope_core::store::StoreWriter;
use tokio::sync::mpsc;

/// Where the latest run's `net_changes` sender lives; the bridge task writes
/// to whichever run is current.
type ActiveSender = Arc<Mutex<Option<mpsc::Sender<()>>>>;

/// `%APPDATA%\NetScope`.
pub fn app_data_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("NetScope")
}

/// `NETSCOPE_RECORD` set to anything non-empty turns on incident recording.
fn record_dir() -> Option<PathBuf> {
    let on = std::env::var_os("NETSCOPE_RECORD").is_some_and(|v| !v.is_empty());
    if !on {
        return None;
    }
    let dir = app_data_dir().join("records");
    match std::fs::create_dir_all(&dir) {
        Ok(()) => Some(dir),
        Err(e) => {
            tracing::warn!(error = %e, dir = %dir.display(), "cannot create record dir; recording off");
            None
        }
    }
}

/// Debug builds only: probe calls panic once when the flag is set, so the
/// supervisor's restart path can be exercised from the UI.
#[cfg(debug_assertions)]
mod panic_probe {
    use std::net::{IpAddr, SocketAddr};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use netscope_core::probe::{ProbeResult, Prober};

    pub struct PanicOnFlag {
        pub inner: Arc<dyn Prober>,
        pub flag: Arc<AtomicBool>,
    }

    impl PanicOnFlag {
        fn check(&self) {
            if self.flag.swap(false, Ordering::SeqCst) {
                panic!("debug_panic_monitor requested a probe panic");
            }
        }
    }

    impl Prober for PanicOnFlag {
        fn icmp(&self, target: IpAddr, ttl: u8, timeout: Duration) -> ProbeResult {
            self.check();
            self.inner.icmp(target, ttl, timeout)
        }

        fn tcp_connect(&self, addr: SocketAddr, timeout: Duration) -> ProbeResult {
            self.check();
            self.inner.tcp_connect(addr, timeout)
        }

        fn dns(&self, server: IpAddr, name: &str, timeout: Duration) -> ProbeResult {
            self.check();
            self.inner.dns(server, name, timeout)
        }
    }
}

/// The right-now test judges with the monitor's anchors and thresholds, so a
/// live verdict and a stored one never disagree about what is healthy.
pub fn live_config() -> LiveConfig {
    let monitor = MonitorConfig::default();
    LiveConfig {
        anchors: monitor.anchors,
        thresholds: monitor.thresholds,
        ..LiveConfig::default()
    }
}

/// Starts the supervised monitor. Must run inside a tokio runtime.
pub fn start(
    store: Arc<StoreWriter>,
    events: mpsc::Sender<MonitorEvent>,
    #[cfg(debug_assertions)] panic_flag: Arc<std::sync::atomic::AtomicBool>,
) -> Result<SupervisorHandle, String> {
    let prober = WinProber::new().map_err(|e| format!("cannot start probing: {e}"))?;
    #[allow(unused_mut)]
    let mut prober: Arc<dyn Prober> = Arc::new(prober);
    #[cfg(debug_assertions)]
    {
        prober = Arc::new(panic_probe::PanicOnFlag {
            inner: prober,
            flag: panic_flag,
        });
    }

    let (watcher, mut watch_rx) = NetWatcher::start();
    if let Some(code) = watcher.registration_error() {
        tracing::warn!(
            code,
            "network change notifications unavailable; relying on the per-tick interface check"
        );
    }
    let active: ActiveSender = Arc::default();
    let bridge_slot = Arc::clone(&active);
    tokio::spawn(async move {
        // Owning the watcher here keeps the OS registration alive.
        let _watcher = watcher;
        while watch_rx.recv().await.is_some() {
            let tx = bridge_slot
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(tx) = tx {
                let _ = tx.try_send(());
            }
        }
    });

    let cfg = MonitorConfig {
        record_dir: record_dir(),
        ..MonitorConfig::default()
    };
    let link = Arc::new(WinLinkReader::new());
    let factory = move || {
        let (tx, rx) = mpsc::channel(1);
        *active.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        MonitorDeps {
            prober: Arc::clone(&prober),
            link: link.clone(),
            iface: Arc::new(SystemIface),
            store: Arc::clone(&store),
            net_changes: rx,
            clock: system_clock(),
        }
    };
    Ok(spawn_supervised(cfg, factory, events))
}

/// Debug-only: the `debug_panic_monitor` acceptance path (paused: restarting,
/// then monitoring again within 2 s), driven through the real supervisor.
#[cfg(all(test, debug_assertions))]
mod tests {
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use netscope_core::model::MonitorHealth;
    use netscope_core::monitor::{
        spawn_supervised, system_clock, IfaceSource, MonitorConfig, MonitorDeps,
    };
    use netscope_core::net::iface::{IfaceError, IfaceInfo};
    use netscope_core::net::link::FakeLinkReader;
    use netscope_core::probe::fake::FakeProber;
    use netscope_core::probe::Prober;
    use netscope_core::store::open_store;
    use tokio::sync::mpsc;
    use tokio::time::timeout;

    use super::panic_probe::PanicOnFlag;

    struct HomeIface;

    impl IfaceSource for HomeIface {
        fn current(&self) -> Result<IfaceInfo, IfaceError> {
            Ok(IfaceInfo {
                adapter: "Wi-Fi".into(),
                is_wifi: true,
                is_vpn: false,
                ipv4: Ipv4Addr::new(192, 168, 0, 245),
                prefix_len: 24,
                gateway: Some(Ipv4Addr::new(192, 168, 0, 1)),
                gateway_mac: Some([0x28, 0x87, 0xBA, 0x4C, 0x10, 0xA2]),
                dns_servers: vec![[192, 168, 0, 1].into()],
                ssid: None,
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn panic_flag_pauses_then_resumes_within_two_seconds() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _) = open_store(&dir.path().join("netscope.db"), 0).unwrap();
        let store = Arc::new(store);
        let flag = Arc::new(AtomicBool::new(false));
        let prober: Arc<dyn Prober> = Arc::new(PanicOnFlag {
            inner: Arc::new(FakeProber::new()),
            flag: Arc::clone(&flag),
        });
        let link = Arc::new(FakeLinkReader::new());
        let cfg = MonitorConfig {
            tick: Duration::from_millis(100),
            ..MonitorConfig::default()
        };
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        // Keep the event channel drained so the monitor never blocks on it.
        tokio::spawn(async move { while ev_rx.recv().await.is_some() {} });

        let handle = spawn_supervised(
            cfg,
            move || MonitorDeps {
                prober: Arc::clone(&prober),
                link: link.clone(),
                iface: Arc::new(HomeIface),
                store: Arc::clone(&store),
                // No network-change notifications in this test.
                net_changes: mpsc::channel(1).1,
                clock: system_clock(),
            },
            ev_tx,
        );
        let mut health = handle.health();
        timeout(
            Duration::from_secs(2),
            health.wait_for(|h| *h == MonitorHealth::Running),
        )
        .await
        .expect("monitor runs")
        .unwrap();
        // Backoff is 1 s, so Paused to Running takes about 1.1 s: ~1 s of slack in the 2 s bound.
        flag.store(true, Ordering::SeqCst);
        timeout(
            Duration::from_secs(2),
            health.wait_for(|h| matches!(h, MonitorHealth::Paused { .. })),
        )
        .await
        .expect("health goes to Paused after the panic")
        .unwrap();
        timeout(
            Duration::from_secs(2),
            health.wait_for(|h| *h == MonitorHealth::Running),
        )
        .await
        .expect("health returns to Running within 2 s")
        .unwrap();
        assert!(
            !flag.load(Ordering::SeqCst),
            "the flag is consumed by the panic"
        );
        handle.shutdown().await;
    }
}
