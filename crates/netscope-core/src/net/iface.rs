//! Default-interface info and network identity.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use netdev::interface::types::InterfaceType;
use sha2::{Digest, Sha256};

use crate::model::NetworkId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IfaceError {
    NoDefaultInterface,
    Os(String),
}

impl fmt::Display for IfaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IfaceError::NoDefaultInterface => write!(f, "no default network interface"),
            IfaceError::Os(msg) => write!(f, "OS error reading interface: {msg}"),
        }
    }
}

impl std::error::Error for IfaceError {}

#[derive(Debug, Clone, PartialEq)]
pub struct IfaceInfo {
    pub adapter: String,
    pub is_wifi: bool,
    pub is_vpn: bool,
    pub ipv4: Ipv4Addr,
    pub prefix_len: u8,
    pub gateway: Option<Ipv4Addr>,
    pub gateway_mac: Option<[u8; 6]>,
    pub dns_servers: Vec<IpAddr>,
    /// Filled later by the link reader; `current_iface` leaves it `None`.
    pub ssid: Option<String>,
}

impl IfaceInfo {
    #[cfg(test)]
    pub(crate) fn test_default() -> Self {
        IfaceInfo {
            adapter: "Wi-Fi".into(),
            is_wifi: true,
            is_vpn: false,
            ipv4: Ipv4Addr::new(192, 168, 0, 245),
            prefix_len: 24,
            gateway: Some(Ipv4Addr::new(192, 168, 0, 1)),
            gateway_mac: Some([0x28, 0x87, 0xBA, 0x4C, 0x10, 0xA2]),
            dns_servers: Vec::new(),
            ssid: None,
        }
    }
}

/// First non-link-local IPv4 entry, falling back to the first entry.
fn pick_ipv4(nets: &[netdev::ipnet::Ipv4Net]) -> Option<&netdev::ipnet::Ipv4Net> {
    nets.iter()
        .find(|n| !n.addr().is_link_local())
        .or_else(|| nets.first())
}

/// Reads the default interface from the OS. Never panics.
pub fn current_iface() -> Result<IfaceInfo, IfaceError> {
    let iface = netdev::get_default_interface().map_err(IfaceError::Os)?;
    let net = pick_ipv4(&iface.ipv4).ok_or(IfaceError::NoDefaultInterface)?;
    let name = iface.name.clone();
    let description = iface.description.clone().unwrap_or_default();
    let adapter = iface.friendly_name.clone().unwrap_or_else(|| name.clone());
    let gateway = iface.gateway.as_ref().and_then(|g| g.ipv4.first().copied());
    let gateway_mac = iface
        .gateway
        .as_ref()
        .map(|g| g.mac_addr.octets())
        .filter(|m| *m != [0u8; 6]);
    Ok(IfaceInfo {
        adapter,
        is_wifi: iface.if_type == InterfaceType::Wireless80211,
        is_vpn: looks_like_vpn(iface.if_type, &name, &description),
        ipv4: net.addr(),
        prefix_len: net.prefix_len(),
        gateway,
        gateway_mac,
        dns_servers: iface.dns_servers.clone(),
        ssid: None,
    })
}

fn hash_id(input: &str) -> NetworkId {
    let digest = Sha256::digest(input.as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Stable, non-reversible id: first 8 bytes of SHA-256 over `"<mac>|<ssid_or_adapter>"`.
pub fn network_id(gateway_mac: [u8; 6], ssid_or_adapter: &str) -> NetworkId {
    let m = gateway_mac;
    let mac = format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    );
    hash_id(&format!("{mac}|{ssid_or_adapter}"))
}

/// Identity for a network whose gateway MAC is never readable (tunnels, PPP):
/// SHA-256 over `"nomac:<gateway_ip>|<adapter>"`. The `nomac:` prefix cannot
/// collide with the hex-and-colon MAC form used by [`network_id`].
pub fn fallback_network_id(gateway: Ipv4Addr, adapter: &str) -> NetworkId {
    hash_id(&format!("nomac:{gateway}|{adapter}"))
}

pub fn network_label(ssid: Option<&str>, id: &str) -> String {
    match ssid {
        Some(s) => s.to_string(),
        None => format!("Network {}", id.get(..4).unwrap_or(id)),
    }
}

/// The netmask of a `/prefix` network; prefixes over 32 count as 32.
pub(crate) fn prefix_mask(prefix: u8) -> u32 {
    match prefix.min(32) {
        0 => 0,
        p => u32::MAX << (32 - u32::from(p)),
    }
}

pub fn in_lan(ip: Ipv4Addr, iface: &IfaceInfo) -> bool {
    let mask = prefix_mask(iface.prefix_len);
    u32::from(ip) & mask == u32::from(iface.ipv4) & mask
}

/// True for tunnel/PPP adapters or names that suggest a VPN. A VPN on the
/// default route skews router and ISP readings (spec §7).
pub fn looks_like_vpn(if_type: InterfaceType, name: &str, description: &str) -> bool {
    if matches!(if_type, InterfaceType::Tunnel | InterfaceType::Ppp) {
        return true;
    }
    const HINTS: [&str; 10] = [
        "vpn",
        "wireguard",
        "tap-",
        "tun",
        "openvpn",
        "tailscale",
        "zerotier",
        "nordlynx",
        "proton",
        "anyconnect",
    ];
    let hay = format!("{name} {description}").to_lowercase();
    HINTS.iter().any(|h| hay.contains(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_id_is_stable_and_distinguishes_ssids() {
        let mac = [0x28, 0x87, 0xBA, 0x4C, 0x10, 0xA2];
        assert_eq!(network_id(mac, "HomeNet"), network_id(mac, "HomeNet"));
        assert_ne!(network_id(mac, "HomeNet"), network_id(mac, "Guest"));
        assert_eq!(network_id(mac, "HomeNet").len(), 16);
        assert!(!network_id(mac, "HomeNet").contains("HomeNet"));
    }

    #[test]
    fn network_id_known_answer() {
        // SHA-256("28:87:ba:4c:10:a2|HomeNet"), first 8 bytes, computed independently.
        assert_eq!(
            network_id([0x28, 0x87, 0xBA, 0x4C, 0x10, 0xA2], "HomeNet"),
            "c450f824318f99e1"
        );
    }

    #[test]
    fn fallback_id_is_stable_and_distinct_from_mac_ids() {
        let gw = Ipv4Addr::new(10, 8, 0, 1);
        assert_eq!(
            fallback_network_id(gw, "VPN"),
            fallback_network_id(gw, "VPN")
        );
        assert_ne!(
            fallback_network_id(gw, "VPN"),
            fallback_network_id(gw, "Other")
        );
        assert_ne!(
            fallback_network_id(gw, "VPN"),
            fallback_network_id(Ipv4Addr::new(10, 8, 0, 2), "VPN")
        );
        assert_ne!(fallback_network_id(gw, "VPN"), network_id([0; 6], "VPN"));
        assert_eq!(fallback_network_id(gw, "VPN").len(), 16);
    }

    #[test]
    fn in_lan_prefix_extremes() {
        let all = IfaceInfo {
            prefix_len: 0,
            ..IfaceInfo::test_default()
        };
        assert!(in_lan("8.8.8.8".parse().unwrap(), &all));
        let host = IfaceInfo {
            prefix_len: 32,
            ..IfaceInfo::test_default()
        };
        assert!(in_lan("192.168.0.245".parse().unwrap(), &host));
        assert!(!in_lan("192.168.0.246".parse().unwrap(), &host));
    }

    #[test]
    fn pick_ipv4_prefers_non_link_local() {
        use netdev::ipnet::Ipv4Net;
        let ll = Ipv4Net::new("169.254.3.4".parse().unwrap(), 16).unwrap();
        let ok = Ipv4Net::new("192.168.0.245".parse().unwrap(), 24).unwrap();
        assert_eq!(pick_ipv4(&[ll, ok]), Some(&ok));
        assert_eq!(pick_ipv4(&[ll]), Some(&ll));
        assert_eq!(pick_ipv4(&[]), None);
    }

    #[test]
    fn label_falls_back_without_ssid() {
        assert_eq!(
            network_label(Some("HomeNet"), "a1b2c3d4e5f60718"),
            "HomeNet"
        );
        assert_eq!(network_label(None, "a1b2c3d4e5f60718"), "Network a1b2");
        assert_eq!(network_label(None, "ab"), "Network ab");
    }

    #[test]
    fn vpn_adapters_are_detected() {
        assert!(looks_like_vpn(InterfaceType::Tunnel, "wg0", ""));
        assert!(looks_like_vpn(
            InterfaceType::Ethernet,
            "Ethernet 3",
            "TAP-Windows Adapter V9"
        ));
        assert!(!looks_like_vpn(
            InterfaceType::Wireless80211,
            "Wi-Fi",
            "Intel(R) Wi-Fi 6 AX201"
        ));
    }

    #[test]
    fn in_lan_uses_prefix() {
        let i = IfaceInfo {
            ipv4: "192.168.0.245".parse().unwrap(),
            prefix_len: 24,
            ..IfaceInfo::test_default()
        };
        assert!(in_lan("192.168.0.1".parse().unwrap(), &i));
        assert!(!in_lan("192.168.1.1".parse().unwrap(), &i));
    }
}
