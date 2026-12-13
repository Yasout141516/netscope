//! ISP hop discovery: the first responding hop outside the home LAN.

use std::net::IpAddr;
use std::time::Duration;

use super::iface::{in_lan, IfaceInfo};
use crate::probe::{ProbeResult, Prober};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IspHop {
    Hop(IpAddr),
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IspDiscovery {
    pub hop: IspHop,
    /// TTL and address of the first public hop, for the trace log.
    pub first_public: Option<(u8, IpAddr)>,
}

const MAX_TTL: u8 = 15;
const HOP_TIMEOUT: Duration = Duration::from_secs(1);

/// True for addresses that are not RFC 1918, CGNAT (100.64/10), loopback or
/// link-local. IPv6 is treated as non-public (the prober is IPv4 only).
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || (a == 100 && (64..=127).contains(&b)))
        }
        IpAddr::V6(_) => false,
    }
}

fn outside_lan(ip: IpAddr, iface: &IfaceInfo) -> bool {
    match ip {
        IpAddr::V4(v4) => !in_lan(v4, iface),
        IpAddr::V6(_) => true,
    }
}

/// Walks TTL 1..=15 towards `anchor`. The first responding hop outside the LAN
/// is the ISP hop (even if private/CGNAT); the walk continues to the first
/// public hop (or the anchor) so the trace log can record it.
pub fn discover_isp_hop(prober: &dyn Prober, iface: &IfaceInfo, anchor: IpAddr) -> IspDiscovery {
    let mut hop = IspHop::Unavailable;
    let mut first_public = None;
    for ttl in 1..=MAX_TTL {
        let (from, is_anchor) = match prober.icmp(anchor, ttl, HOP_TIMEOUT) {
            ProbeResult::TtlExpired { from, .. } => (from, false),
            ProbeResult::Reply { from, .. } => (from, true),
            // Silent hops are normal; probe errors tell us nothing.
            ProbeResult::Timeout | ProbeResult::Error(_) => continue,
        };
        if !outside_lan(from, iface) {
            continue;
        }
        if hop == IspHop::Unavailable {
            hop = IspHop::Hop(from);
        }
        if is_public(from) {
            first_public = Some((ttl, from));
            break;
        }
        if is_anchor {
            break;
        }
    }
    IspDiscovery { hop, first_public }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::fake::{FakeProber, ProbeKey};

    fn iface() -> IfaceInfo {
        IfaceInfo {
            ipv4: "192.168.0.245".parse().unwrap(),
            prefix_len: 24,
            gateway: Some("192.168.0.1".parse().unwrap()),
            ..IfaceInfo::test_default()
        }
    }

    fn ttl(ip: &str) -> ProbeResult {
        ProbeResult::TtlExpired {
            rtt_ms: 5.0,
            from: ip.parse().unwrap(),
        }
    }

    #[test]
    fn first_hop_outside_lan_is_isp_even_if_cgnat() {
        let a: IpAddr = "1.1.1.1".parse().unwrap();
        let p = FakeProber::new()
            .script(ProbeKey::Icmp(a, 1), vec![ttl("192.168.0.1")])
            .script(ProbeKey::Icmp(a, 2), vec![ttl("100.64.3.1")]);
        let d = discover_isp_hop(&p, &iface(), a);
        assert_eq!(d.hop, IspHop::Hop("100.64.3.1".parse().unwrap()));
    }

    #[test]
    fn private_isp_hops_count_as_isp_and_first_public_is_recorded() {
        let a: IpAddr = "1.1.1.1".parse().unwrap();
        let mut p = FakeProber::new().script(ProbeKey::Icmp(a, 1), vec![ttl("192.168.0.1")]);
        let hops = [
            "10.0.208.1",
            "172.20.50.21",
            "192.168.204.6",
            "172.20.60.9",
            "10.162.146.13",
            "10.225.153.1",
            "10.225.153.130",
            "203.0.113.9",
        ];
        for (i, h) in hops.iter().enumerate() {
            p = p.script(ProbeKey::Icmp(a, i as u8 + 2), vec![ttl(h)]);
        }
        p = p.script(
            ProbeKey::Icmp(a, 10),
            vec![ProbeResult::Reply {
                rtt_ms: 9.0,
                from: a,
            }],
        );
        let d = discover_isp_hop(&p, &iface(), a);
        assert_eq!(d.hop, IspHop::Hop("10.0.208.1".parse().unwrap()));
        assert_eq!(d.first_public, Some((9, "203.0.113.9".parse().unwrap())));
    }

    #[test]
    fn silent_hops_are_skipped() {
        let a: IpAddr = "1.1.1.1".parse().unwrap();
        let p = FakeProber::new()
            .script(ProbeKey::Icmp(a, 1), vec![ttl("192.168.0.1")])
            .script(ProbeKey::Icmp(a, 4), vec![ttl("10.1.1.1")]);
        let d = discover_isp_hop(&p, &iface(), a);
        assert_eq!(d.hop, IspHop::Hop("10.1.1.1".parse().unwrap()));
        assert_eq!(d.first_public, None);
    }

    #[test]
    fn anchor_reply_counts_as_first_public_and_stops() {
        let a: IpAddr = "8.8.8.8".parse().unwrap();
        let p = FakeProber::new()
            .script(ProbeKey::Icmp(a, 1), vec![ttl("192.168.0.1")])
            .script(
                ProbeKey::Icmp(a, 2),
                vec![ProbeResult::Reply {
                    rtt_ms: 3.0,
                    from: a,
                }],
            );
        let d = discover_isp_hop(&p, &iface(), a);
        assert_eq!(d.hop, IspHop::Hop(a));
        assert_eq!(d.first_public, Some((2, a)));
    }

    #[test]
    fn no_responding_hop_is_unavailable() {
        let d = discover_isp_hop(&FakeProber::new(), &iface(), "1.1.1.1".parse().unwrap());
        assert_eq!(d.hop, IspHop::Unavailable);
        assert_eq!(d.first_public, None);
    }

    #[test]
    fn all_errors_is_unavailable() {
        let a: IpAddr = "1.1.1.1".parse().unwrap();
        let err = ProbeResult::Error(crate::probe::WinApiError {
            call: "IcmpSendEcho2",
            code: 1,
        });
        let mut p = FakeProber::new();
        for t in 1..=15 {
            p = p.script(ProbeKey::Icmp(a, t), vec![err.clone()]);
        }
        assert_eq!(discover_isp_hop(&p, &iface(), a).hop, IspHop::Unavailable);
    }

    #[test]
    fn lan_only_responses_are_unavailable() {
        let a: IpAddr = "1.1.1.1".parse().unwrap();
        let p = FakeProber::new().script(ProbeKey::Icmp(a, 1), vec![ttl("192.168.0.1")]);
        assert_eq!(discover_isp_hop(&p, &iface(), a).hop, IspHop::Unavailable);
    }

    #[test]
    fn public_classifier() {
        for s in [
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "169.254.1.1",
        ] {
            assert!(!is_public(s.parse().unwrap()), "{s}");
        }
        for s in [
            "1.1.1.1",
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "203.0.113.9",
        ] {
            assert!(is_public(s.parse().unwrap()), "{s}");
        }
        assert!(!is_public("::1".parse().unwrap()));
    }
}
