//! Scriptable `LanAccess` and friends for tests, and the addresses they use
//! (also reused by the app's own tests).

use std::collections::HashMap;
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::mac::is_private_mac;
use super::ports::PortProbe;
use super::{ArpResult, LanAccess, MdnsHost, NameSource, NeighborEntry};
use crate::probe::WinApiError;
use crate::store::KnownDevice;

/// The test router's MAC (a TP-Link prefix).
pub const GW: [u8; 6] = [0x28, 0x87, 0xBA, 0x4C, 0x10, 0xA2];

/// `192.168.0.n`, on the test LAN.
pub fn ip(n: u8) -> Ipv4Addr {
    Ipv4Addr::new(192, 168, 0, n)
}

/// A device MAC with a registered vendor prefix.
pub fn mac(n: u8) -> [u8; 6] {
    [0x50, 0xA6, 0xD8, 0x00, 0x00, n]
}

/// A private (locally administered) MAC.
pub fn private(n: u8) -> [u8; 6] {
    [0x02, 0x00, 0x00, 0x00, 0x00, n]
}

/// A stored device at `ip(n)`; nothing else is known about it.
pub fn known(mac: [u8; 6], n: u8, hostname: Option<&str>) -> KnownDevice {
    KnownDevice {
        mac,
        ip: ip(n),
        vendor: None,
        hostname: hostname.map(str::to_string),
        origin: None,
        services: vec![],
        ports: vec![],
        private_mac: is_private_mac(mac),
        last_seen_ms: 0,
        ports_checked_ms: None,
    }
}

#[derive(Default)]
pub struct FakeLan {
    answers: HashMap<Ipv4Addr, [u8; 6]>,
    errors: HashMap<Ipv4Addr, u32>,
    table: Vec<NeighborEntry>,
    own: Option<[u8; 6]>,
    delay: Duration,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    resolve_calls: AtomicUsize,
}

impl FakeLan {
    pub fn answer(mut self, ip: Ipv4Addr, mac: [u8; 6]) -> Self {
        self.answers.insert(ip, mac);
        self
    }

    pub fn error(mut self, ip: Ipv4Addr, code: u32) -> Self {
        self.errors.insert(ip, code);
        self
    }

    pub fn neighbor(mut self, ip: Ipv4Addr, mac: [u8; 6], reachable: bool) -> Self {
        self.table.push(NeighborEntry { ip, mac, reachable });
        self
    }

    pub fn own(mut self, mac: [u8; 6]) -> Self {
        self.own = Some(mac);
        self
    }

    pub fn delay(mut self, d: Duration) -> Self {
        self.delay = d;
        self
    }

    /// Highest number of `resolve` calls that overlapped.
    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }

    pub fn resolve_calls(&self) -> usize {
        self.resolve_calls.load(Ordering::SeqCst)
    }
}

impl LanAccess for FakeLan {
    fn resolve(&self, target: Ipv4Addr, _src: Ipv4Addr) -> ArpResult {
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        if let Some(code) = self.errors.get(&target) {
            return ArpResult::Error(WinApiError {
                call: "SendARP",
                code: *code,
            });
        }
        match self.answers.get(&target) {
            Some(mac) => ArpResult::Found(*mac),
            None => ArpResult::Absent,
        }
    }

    fn neighbors(&self) -> Result<Vec<NeighborEntry>, WinApiError> {
        Ok(self.table.clone())
    }

    fn own_mac(&self) -> Option<[u8; 6]> {
        self.own
    }
}

/// Scriptable `NameSource` for tests.
#[derive(Default)]
pub struct FakeNames {
    rdns: HashMap<Ipv4Addr, String>,
    netbios: HashMap<Ipv4Addr, String>,
    mdns: Vec<MdnsHost>,
    delay: Duration,
    rdns_calls: AtomicUsize,
    netbios_calls: AtomicUsize,
    mdns_calls: AtomicUsize,
    mdns_ifaces: Mutex<Vec<Ipv4Addr>>,
}

impl FakeNames {
    pub fn rdns(mut self, ip: Ipv4Addr, name: &str) -> Self {
        self.rdns.insert(ip, name.to_string());
        self
    }

    pub fn netbios(mut self, ip: Ipv4Addr, name: &str) -> Self {
        self.netbios.insert(ip, name.to_string());
        self
    }

    pub fn mdns(mut self, host: MdnsHost) -> Self {
        self.mdns.push(host);
        self
    }

    /// Every lookup sleeps this long first.
    pub fn delay(mut self, d: Duration) -> Self {
        self.delay = d;
        self
    }

    pub fn rdns_calls(&self) -> usize {
        self.rdns_calls.load(Ordering::SeqCst)
    }

    pub fn netbios_calls(&self) -> usize {
        self.netbios_calls.load(Ordering::SeqCst)
    }

    pub fn mdns_calls(&self) -> usize {
        self.mdns_calls.load(Ordering::SeqCst)
    }

    /// The interface address each mDNS browse was limited to, in call order.
    pub fn mdns_ifaces(&self) -> Vec<Ipv4Addr> {
        self.mdns_ifaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn pause(&self) {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
    }
}

impl NameSource for FakeNames {
    fn reverse_dns(&self, _router: Ipv4Addr, ip: Ipv4Addr, _timeout: Duration) -> Option<String> {
        self.rdns_calls.fetch_add(1, Ordering::SeqCst);
        self.pause();
        self.rdns.get(&ip).cloned()
    }

    fn netbios(&self, ip: Ipv4Addr, _timeout: Duration) -> Option<String> {
        self.netbios_calls.fetch_add(1, Ordering::SeqCst);
        self.pause();
        self.netbios.get(&ip).cloned()
    }

    fn mdns_browse(&self, iface: Ipv4Addr, _window: Duration) -> Vec<MdnsHost> {
        self.mdns_calls.fetch_add(1, Ordering::SeqCst);
        self.mdns_ifaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(iface);
        self.pause();
        self.mdns.clone()
    }
}

/// Scriptable `PortProbe` for tests.
#[derive(Default)]
pub struct FakePorts {
    open: HashSet<(Ipv4Addr, u16)>,
    delay: Duration,
    slow: HashMap<Ipv4Addr, Duration>,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    calls: AtomicUsize,
}

impl FakePorts {
    pub fn open(mut self, ip: Ipv4Addr, port: u16) -> Self {
        self.open.insert((ip, port));
        self
    }

    pub fn delay(mut self, d: Duration) -> Self {
        self.delay = d;
        self
    }

    /// Probes of this IP sleep this long (instead of the general delay).
    pub fn delay_for(mut self, ip: Ipv4Addr, d: Duration) -> Self {
        self.slow.insert(ip, d);
        self
    }

    /// Highest number of `is_open` calls that overlapped.
    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl PortProbe for FakePorts {
    fn is_open(&self, addr: SocketAddrV4, _timeout: Duration) -> bool {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        let wait = self.slow.get(addr.ip()).copied().unwrap_or(self.delay);
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.open.contains(&(*addr.ip(), addr.port()))
    }
}
