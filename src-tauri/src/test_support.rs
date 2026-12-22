//! Fixtures shared by the app's tests. No real network.

use std::net::Ipv4Addr;
use std::sync::Arc;

use netscope_core::model::Profile;
use netscope_core::monitor::IfaceSource;
use netscope_core::net::iface::{IfaceError, IfaceInfo};
use netscope_core::store::{open_store, ReadPool};

use crate::events::NetworkChanged;
use crate::state::AppState;

/// A state on a fresh database in a temporary folder; keep the folder alive.
pub fn temp_state() -> (tempfile::TempDir, AppState) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("netscope.db");
    let (writer, _) = open_store(&path, 0).unwrap();
    let state = AppState::new(ReadPool::open(&path).unwrap(), Arc::new(writer));
    (dir, state)
}

/// The monitor's status for network `id`, "Home Wi-Fi", with no VPN and a
/// known router.
pub fn home_status(id: &str, profile: Profile) -> NetworkChanged {
    NetworkChanged {
        network_id: Some(id.into()),
        label: "Home Wi-Fi".into(),
        profile,
        vpn: false,
        identity_fallback: false,
    }
}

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
