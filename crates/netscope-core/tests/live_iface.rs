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

#[test]
fn link_reader_smoke() {
    use netscope_core::net::link::{LinkReader, WinLinkReader};
    let r = WinLinkReader::new();
    let w = r.wifi();
    assert!(w.is_ok(), "wifi() failed: {w:?}");
    let link = w.unwrap();
    assert!(
        (-100..=0).contains(&link.rssi_dbm),
        "rssi {}",
        link.rssi_dbm
    );
    // Never print the SSID itself: the repo is public.
    println!(
        "rssi={} ssid_present={} link_mbps={:?}",
        link.rssi_dbm,
        link.ssid.is_some(),
        link.link_mbps
    );
    assert!(r.bytes_total().is_some());
}

#[test]
fn net_watcher_starts_and_drops() {
    let (w, _rx) = netscope_core::net::watch::NetWatcher::start();
    assert!(w.registration_error().is_none());
    drop(w);
}
