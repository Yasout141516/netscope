//! Probing abstraction: a blocking `Prober` trait (callers use `spawn_blocking`).

use std::fmt;
#[cfg(windows)]
use std::net::Ipv4Addr;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub mod dns;
pub mod fake;
#[cfg(windows)]
pub mod win;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WinApiError {
    pub call: &'static str,
    pub code: u32,
}

impl fmt::Display for WinApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed ({})", self.call, self.code)
    }
}

impl std::error::Error for WinApiError {}

/// A DNS or NetBIOS transaction id that differs between calls and sockets.
pub(crate) fn fresh_id() -> u16 {
    static COUNTER: AtomicU16 = AtomicU16::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
    ((nanos ^ (nanos >> 16)) as u16) ^ c.wrapping_mul(0x9E37)
}

/// An IPv4 address as the IP Helper APIs take it: network byte order.
#[cfg(windows)]
pub(crate) fn ip_to_u32(ip: Ipv4Addr) -> u32 {
    u32::from_ne_bytes(ip.octets())
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProbeResult {
    Reply { rtt_ms: f64, from: IpAddr },
    TtlExpired { rtt_ms: f64, from: IpAddr },
    Timeout,
    Error(WinApiError),
}

pub trait Prober: Send + Sync + 'static {
    fn icmp(&self, target: IpAddr, ttl: u8, timeout: Duration) -> ProbeResult;
    fn tcp_connect(&self, addr: SocketAddr, timeout: Duration) -> ProbeResult;
    fn dns(&self, server: IpAddr, name: &str, timeout: Duration) -> ProbeResult;
}
