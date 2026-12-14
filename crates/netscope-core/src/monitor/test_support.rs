//! Shared fixtures for the monitor tests. No real network, no `%APPDATA%`.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::{Clock, IfaceSource, MonitorConfig, MonitorDeps, ProbeExec};
use crate::net::iface::{IfaceError, IfaceInfo};
use crate::net::link::{FakeLinkReader, WifiLink};
use crate::probe::fake::{FakeProber, ProbeKey};
use crate::probe::ProbeResult;
use crate::store::{open_store, StoreWriter};

pub const BASE_MS: i64 = 1_700_000_000_000;

pub fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

pub fn reply(rtt_ms: f64, from: &str) -> ProbeResult {
    ProbeResult::Reply {
        rtt_ms,
        from: ip(from),
    }
}

/// Mutable interface: tests switch networks or drop the gateway.
#[derive(Clone)]
pub struct FakeIface(Arc<Mutex<Result<IfaceInfo, IfaceError>>>);

impl FakeIface {
    pub fn new(info: IfaceInfo) -> Self {
        Self(Arc::new(Mutex::new(Ok(info))))
    }
    pub fn set(&self, info: IfaceInfo) {
        *self.0.lock().unwrap() = Ok(info);
    }
}

impl IfaceSource for FakeIface {
    fn current(&self) -> Result<IfaceInfo, IfaceError> {
        self.0.lock().unwrap().clone()
    }
}

pub fn home_iface() -> IfaceInfo {
    IfaceInfo {
        dns_servers: vec![ip("192.168.0.1")],
        ..IfaceInfo::test_default()
    }
}

pub fn test_cfg() -> MonitorConfig {
    MonitorConfig {
        probe_exec: ProbeExec::Inline,
        ..MonitorConfig::default()
    }
}

/// Everything answers; the ISP hop is 203.0.113.9 (RTT 5 ms).
pub fn healthy_prober() -> FakeProber {
    FakeProber::new()
        .script(
            ProbeKey::Icmp(ip("192.168.0.1"), 64),
            vec![reply(2.0, "192.168.0.1")],
        )
        .script(
            ProbeKey::Icmp(ip("1.1.1.1"), 64),
            vec![reply(10.0, "1.1.1.1")],
        )
        .script(
            ProbeKey::Icmp(ip("8.8.8.8"), 64),
            vec![reply(12.0, "8.8.8.8")],
        )
        .script(
            ProbeKey::Icmp(ip("1.1.1.1"), 1),
            vec![ProbeResult::TtlExpired {
                rtt_ms: 5.0,
                from: ip("203.0.113.9"),
            }],
        )
        .script(
            ProbeKey::Icmp(ip("203.0.113.9"), 64),
            vec![reply(5.0, "203.0.113.9")],
        )
        .script(
            ProbeKey::Dns(ip("192.168.0.1")),
            vec![reply(20.0, "192.168.0.1")],
        )
}

/// Healthy except DNS, which never answers: DNS goes Slow on the second tick
/// (an incident opens) and Down on the third.
pub fn dns_down_prober() -> FakeProber {
    healthy_prober().script(ProbeKey::Dns(ip("192.168.0.1")), vec![ProbeResult::Timeout])
}

pub fn ok_link() -> Arc<FakeLinkReader> {
    let l = FakeLinkReader::new();
    *l.wifi.lock().unwrap() = Ok(WifiLink {
        ssid: None,
        rssi_dbm: -60,
        link_mbps: None,
    });
    *l.bytes.lock().unwrap() = Some(1000);
    Arc::new(l)
}

pub fn ssid_link(ssid: &str) -> Arc<FakeLinkReader> {
    let l = ok_link();
    *l.wifi.lock().unwrap() = Ok(WifiLink {
        ssid: Some(ssid.into()),
        rssi_dbm: -55,
        link_mbps: None,
    });
    l
}

#[derive(Clone)]
pub struct Fixture {
    _dir: Arc<tempfile::TempDir>,
    pub path: PathBuf,
    pub store: Arc<StoreWriter>,
    pub clock: Clock,
}

impl Fixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("netscope.db");
        let (store, _) = open_store(&path, BASE_MS).unwrap();
        let base = Instant::now();
        Fixture {
            _dir: Arc::new(dir),
            path,
            store: Arc::new(store),
            clock: Arc::new(move || BASE_MS + base.elapsed().as_millis() as i64),
        }
    }

    pub fn deps(&self, prober: FakeProber, iface: FakeIface) -> MonitorDeps {
        self.deps_with(prober, iface, ok_link(), mpsc::channel(1).1)
    }

    pub fn deps_with(
        &self,
        prober: FakeProber,
        iface: FakeIface,
        link: Arc<FakeLinkReader>,
        net_changes: mpsc::Receiver<()>,
    ) -> MonitorDeps {
        MonitorDeps {
            prober: Arc::new(prober),
            link,
            iface: Arc::new(iface),
            store: Arc::clone(&self.store),
            net_changes,
            clock: Arc::clone(&self.clock),
        }
    }

    /// Flushes the writer, then opens a read connection.
    pub fn db(&self) -> Connection {
        self.store.flush();
        Connection::open(&self.path).unwrap()
    }
}
