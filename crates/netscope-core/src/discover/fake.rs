//! Scriptable `LanAccess` for tests (also reused by the app's own tests).

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::{ArpResult, LanAccess, NeighborEntry};
use crate::probe::WinApiError;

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
