//! Fixtures shared by the app's tests. No real network.

use std::net::Ipv4Addr;

use netscope_core::monitor::IfaceSource;
use netscope_core::net::iface::{IfaceError, IfaceInfo};

/// This PC on a home Wi-Fi /24: 192.168.0.245, router 192.168.0.1.
pub struct HomeIface;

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
