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

impl ScanKind {
    /// The text stored in `device_scans.kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            ScanKind::Manual => "manual",
            ScanKind::Join => "join",
            ScanKind::Light => "light",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "manual" => Some(ScanKind::Manual),
            "join" => Some(ScanKind::Join),
            "light" => Some(ScanKind::Light),
            _ => None,
        }
    }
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
    /// Browses on the interface that owns `iface` only, for `window`.
    fn mdns_browse(&self, iface: Ipv4Addr, window: Duration) -> Vec<MdnsHost>;
}

/// Shown to the user through its `Display` copy; not a wire type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanError {
    NoInterface,
    NoGateway,
    Vpn,
    TooLarge {
        addresses: u32,
    },
    Arp(WinApiError),
    NetworkChanged,
    /// Identify found nobody, or another device, at the stored address.
    NotAnswering,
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
            ScanError::NotAnswering => write!(
                f,
                "That device isn't answering at its last address. Scan the network to find it again."
            ),
        }
    }
}

impl std::error::Error for ScanError {}

/// A name a device announced, made safe to store and show: control characters,
/// bidi overrides and isolates, and zero-width or format characters removed,
/// then trimmed. `None` when nothing is left. Every name from the LAN (mDNS,
/// NetBIOS, reverse DNS) goes through this before it is stored.
pub fn clean_name(name: &str) -> Option<String> {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c,
                '\u{200B}'..='\u{200F}' // zero-width space/joiners, LRM, RLM
                | '\u{202A}'..='\u{202E}' // bidi embeddings and overrides
                | '\u{2066}'..='\u{2069}' // bidi isolates
                | '\u{FEFF}') // zero-width no-break space (BOM)
    };
    let kept: String = name.chars().filter(|c| !hidden(*c)).collect();
    let kept = kept.trim();
    (!kept.is_empty()).then(|| kept.to_string())
}

#[cfg(test)]
mod tests {
    use super::clean_name;

    #[test]
    fn clean_name_strips_control_bidi_and_zero_width_characters() {
        assert_eq!(
            clean_name("Living-Room-TV").as_deref(),
            Some("Living-Room-TV")
        );
        assert_eq!(clean_name("  printer \0\0").as_deref(), Some("printer"));
        assert_eq!(clean_name("pc\r\n\t\x07name").as_deref(), Some("pcname"));
        assert_eq!(clean_name("\u{7F}tv\u{9B}").as_deref(), Some("tv"));
        // a right-to-left override that would show "exe.txt" as "txt.exe"
        assert_eq!(
            clean_name("evil\u{202E}txt.exe").as_deref(),
            Some("eviltxt.exe")
        );
        for c in [
            '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{2066}', '\u{2067}', '\u{2068}',
            '\u{2069}',
        ] {
            assert_eq!(
                clean_name(&format!("a{c}b")).as_deref(),
                Some("ab"),
                "{:X}",
                c as u32
            );
        }
        for c in [
            '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{FEFF}',
        ] {
            assert_eq!(
                clean_name(&format!("a{c}b")).as_deref(),
                Some("ab"),
                "{:X}",
                c as u32
            );
        }
        // letters outside ASCII are kept
        assert_eq!(clean_name("Café-Pixel").as_deref(), Some("Café-Pixel"));
    }

    #[test]
    fn clean_name_drops_a_name_with_nothing_left() {
        assert_eq!(clean_name(""), None);
        assert_eq!(clean_name("   "), None);
        assert_eq!(clean_name("\0\u{202E}\u{200B}\u{FEFF} \n"), None);
    }
}
