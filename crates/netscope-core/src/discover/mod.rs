//! LAN discovery: ARP sweep, neighbour table and MAC helpers.

use std::fmt;
use std::net::Ipv4Addr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::probe::WinApiError;

pub mod enrich;
pub mod fake;
pub mod kind;
pub mod mac;
pub mod mdns;
pub mod names;
pub mod netbios;
pub mod ports;
pub mod reconcile;
pub mod scan;
pub mod subnet;
pub mod sweep;
#[cfg(windows)]
pub mod win;

/// How much of an oversized subnet a sweep covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum SweepScope {
    Capped,
    Full,
}

/// What triggered a scan, and so how much work it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum ScanKind {
    Manual,
    Join,
    Light,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Neighbor {
    pub ip: Ipv4Addr,
    pub mac: [u8; 6],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArpResult {
    Found([u8; 6]),
    Absent,
    Error(WinApiError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeighborEntry {
    pub ip: Ipv4Addr,
    pub mac: [u8; 6],
    pub reachable: bool,
}

/// Blocking access to the local link layer (a fake in tests).
pub trait LanAccess: Send + Sync + 'static {
    fn resolve(&self, target: Ipv4Addr, src: Ipv4Addr) -> ArpResult;
    fn neighbors(&self) -> Result<Vec<NeighborEntry>, WinApiError>;
    fn own_mac(&self) -> Option<[u8; 6]>;
}

/// A host that announced itself over mDNS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdnsHost {
    pub ip: Ipv4Addr,
    pub hostname: Option<String>,
    /// Short forms such as `_airplay._tcp`, sorted and deduped.
    pub services: Vec<String>,
}

/// Blocking name lookups (a fake in tests). Safe to call from several threads.
pub trait NameSource: Send + Sync + 'static {
    fn reverse_dns(&self, router: Ipv4Addr, ip: Ipv4Addr, timeout: Duration) -> Option<String>;
    fn netbios(&self, ip: Ipv4Addr, timeout: Duration) -> Option<String>;
    fn mdns_browse(&self, window: Duration) -> Vec<MdnsHost>;
}

/// Shown to the user through its `Display` copy; not a wire type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanError {
    NoInterface,
    NoGateway,
    Vpn,
    TooLarge { addresses: u32 },
    Arp(WinApiError),
    NetworkChanged,
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::NoInterface => write!(f, "This PC isn't connected to a network."),
            ScanError::NoGateway => write!(
                f,
                "This network has no router address, so there is nothing to scan."
            ),
            ScanError::Vpn => write!(f, "Scanning is paused while a VPN carries your traffic."),
            ScanError::TooLarge { .. } => write!(
                f,
                "This network is too big to scan in full (more than 4,094 addresses)."
            ),
            ScanError::Arp(e) => write!(f, "Couldn't scan: {} failed ({}).", e.call, e.code),
            ScanError::NetworkChanged => write!(
                f,
                "The network changed during the scan, so its results were not saved."
            ),
        }
    }
}

impl std::error::Error for ScanError {}
