#![cfg(all(windows, feature = "live"))]

use netscope_core::net::iface::current_iface;

#[test]
fn current_iface_smoke() {
    let info = current_iface();
    assert!(info.is_ok(), "current_iface failed: {info:?}");
    let i = info.unwrap();
    // Deliberately no MAC or IP in the output: the repo is public.
    println!(
        "adapter={:?} is_wifi={} is_vpn={} gateway_present={} gateway_mac_present={}",
        i.adapter,
        i.is_wifi,
        i.is_vpn,
        i.gateway.is_some(),
        i.gateway_mac.is_some()
    );
}
