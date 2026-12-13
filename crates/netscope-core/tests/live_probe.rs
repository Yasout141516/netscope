#![cfg(all(windows, feature = "live"))]
//! Live probes against the real network. Run with `--features live`.

use std::time::Duration;

use netscope_core::probe::win::WinProber;
use netscope_core::probe::{ProbeResult, Prober};

#[test]
fn icmp_loopback_replies() {
    let p = WinProber::new().unwrap();
    let r = p.icmp("127.0.0.1".parse().unwrap(), 64, Duration::from_secs(1));
    match r {
        ProbeResult::Reply { rtt_ms, .. } => assert!(rtt_ms.is_finite() && rtt_ms >= 0.0),
        other => panic!("expected Reply, got {other:?}"),
    }
}

#[test]
fn icmp_ttl1_to_internet_expires_at_gateway() {
    let p = WinProber::new().unwrap();
    let r = p.icmp("1.1.1.1".parse().unwrap(), 1, Duration::from_secs(1));
    assert!(matches!(r, ProbeResult::TtlExpired { .. }), "got {r:?}");
}

#[test]
fn tcp_to_closed_local_port_is_not_reply() {
    let p = WinProber::new().unwrap();
    let r = p.tcp_connect("127.0.0.1:9".parse().unwrap(), Duration::from_millis(300));
    assert!(!matches!(r, ProbeResult::Reply { .. }), "got {r:?}");
}

#[test]
fn dns_to_public_server_resolves() {
    let p = WinProber::new().unwrap();
    let r = p.dns(
        "1.1.1.1".parse().unwrap(),
        "example.com",
        Duration::from_secs(1),
    );
    assert!(matches!(r, ProbeResult::Reply { .. }), "got {r:?}");
}
