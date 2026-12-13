//! Probing abstraction: a blocking `Prober` trait (callers use `spawn_blocking`).

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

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
