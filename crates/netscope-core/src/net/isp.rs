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
/// A detailed trace stops after this many consecutive fully silent TTLs.
const MAX_SILENT_TTLS: u8 = 4;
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

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum HopRole {
    Router,
    Lan,
    /// The discovered ISP hop.
    Provider,
    Transit,
    /// The anchor's own reply.
    Internet,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq)]
pub struct TraceHop {
    pub ttl: u8,
    pub addr: Option<String>,
    pub rtt_ms: Option<f64>,
    /// Share of the hop's probes that got no reply; `None` for a single probe.
    pub loss_pct: Option<f64>,
    pub role: HopRole,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct RouteTrace {
    pub ts_ms: i64,
    pub hops: Vec<TraceHop>,
}

impl RouteTrace {
    /// The discovered ISP hop, if the trace found one.
    pub fn provider_hop(&self) -> Option<&TraceHop> {
        self.hops.iter().find(|h| h.role == HopRole::Provider)
    }

    /// A detailed trace (several probes per hop, so each hop has a loss
    /// figure). The monitor takes one when an incident opens.
    pub fn is_detailed(&self) -> bool {
        self.hops.iter().any(|h| h.loss_pct.is_some())
    }
}

/// Walks TTL 1..=15 towards `anchor`, sending `probes_per_hop` probes per TTL,
/// and stops after the anchor replies. A silent hop has no address and the
/// `Transit` role.
pub fn trace_route(
    prober: &dyn Prober,
    iface: &IfaceInfo,
    anchor: IpAddr,
    probes_per_hop: u8,
) -> (IspDiscovery, Vec<TraceHop>) {
    // Only the detailed (multi-probe) trace gives up on a dead path; the
    // single-probe discovery keeps walking so it cannot miss a later ISP hop.
    let max_silent = (probes_per_hop > 1).then_some(MAX_SILENT_TTLS);
    walk(prober, iface, anchor, probes_per_hop, false, max_silent)
}

/// Walks TTL 1..=15 towards `anchor`. The first responding hop outside the LAN
/// is the ISP hop (even if private/CGNAT); the walk continues to the first
/// public hop (or the anchor) so the trace log can record it.
pub fn discover_isp_hop(prober: &dyn Prober, iface: &IfaceInfo, anchor: IpAddr) -> IspDiscovery {
    walk(prober, iface, anchor, 1, true, None).0
}

fn walk(
    prober: &dyn Prober,
    iface: &IfaceInfo,
    anchor: IpAddr,
    probes_per_hop: u8,
    stop_at_first_public: bool,
    max_silent: Option<u8>,
) -> (IspDiscovery, Vec<TraceHop>) {
    let probes = probes_per_hop.max(1);
    let mut hop = IspHop::Unavailable;
    let mut first_public = None;
    let mut hops = Vec::new();
    let mut silent_run = 0u8;
    for ttl in 1..=MAX_TTL {
        let mut found: Option<(IpAddr, bool)> = None;
        let mut rtts = Vec::new();
        let mut silent = 0u32;
        for _ in 0..probes {
            match prober.icmp(anchor, ttl, HOP_TIMEOUT) {
                ProbeResult::TtlExpired { from, rtt_ms } => {
                    found.get_or_insert((from, false));
                    rtts.push(rtt_ms);
                }
                ProbeResult::Reply { from, rtt_ms } => {
                    found.get_or_insert((from, true));
                    rtts.push(rtt_ms);
                }
                // Silent hops are normal; probe errors tell us nothing.
                ProbeResult::Timeout | ProbeResult::Error(_) => silent += 1,
            }
        }
        let loss_pct = (probes > 1).then(|| f64::from(silent) * 100.0 / f64::from(probes));
        silent_run = if found.is_some() { 0 } else { silent_run + 1 };
        let Some((from, is_anchor)) = found else {
            hops.push(TraceHop {
                ttl,
                addr: None,
                rtt_ms: None,
                loss_pct,
                role: HopRole::Transit,
            });
            if max_silent.is_some_and(|k| silent_run >= k) {
                break;
            }
            continue;
        };
        let outside = outside_lan(from, iface);
        let is_gateway = matches!(from, IpAddr::V4(v4) if Some(v4) == iface.gateway);
        let role = if is_anchor {
            HopRole::Internet
        } else if is_gateway {
            HopRole::Router
        } else if !outside {
            HopRole::Lan
        } else if hop == IspHop::Unavailable {
            HopRole::Provider
        } else {
            HopRole::Transit
        };
        hops.push(TraceHop {
            ttl,
            addr: Some(from.to_string()),
            rtt_ms: Some(rtts.iter().sum::<f64>() / rtts.len() as f64),
            loss_pct,
            role,
        });
        if outside {
            // The anchor is the internet itself, never the provider's hop.
            if hop == IspHop::Unavailable && !is_anchor {
                hop = IspHop::Hop(from);
            }
            if first_public.is_none() && is_public(from) {
                first_public = Some((ttl, from));
                if stop_at_first_public {
                    break;
                }
            }
        }
        // The discovery walk never stopped on an in-LAN anchor reply; keep it so.
        if is_anchor && (outside || !stop_at_first_public) {
            break;
        }
    }
    (IspDiscovery { hop, first_public }, hops)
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
        // R3: the anchor is the internet, never the provider hop.
        assert_eq!(d.hop, IspHop::Unavailable);
        assert_eq!(d.first_public, Some((2, a)));
    }

    #[test]
    fn an_anchor_behind_silent_hops_is_not_the_provider_hop() {
        // R3: router -> silent -> silent -> anchor.
        let a: IpAddr = "8.8.8.8".parse().unwrap();
        let p = FakeProber::new()
            .script(ProbeKey::Icmp(a, 1), vec![ttl("192.168.0.1")])
            .script(ProbeKey::Icmp(a, 4), vec![reply_from(a, 9.0)]);
        assert_eq!(discover_isp_hop(&p, &iface(), a).hop, IspHop::Unavailable);
        let (d, hops) = trace_route(&p, &iface(), a, 1);
        assert_eq!(d.hop, IspHop::Unavailable);
        assert!(hops.iter().all(|h| h.role != HopRole::Provider));
        assert_eq!(hops.last().map(|h| h.role), Some(HopRole::Internet));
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

    fn reply_from(ip: IpAddr, rtt: f64) -> ProbeResult {
        ProbeResult::Reply {
            rtt_ms: rtt,
            from: ip,
        }
    }

    #[test]
    fn trace_lists_every_ttl_until_the_anchor() {
        let a: IpAddr = "1.1.1.1".parse().unwrap();
        let p = FakeProber::new()
            .script(ProbeKey::Icmp(a, 1), vec![ttl("192.168.0.1")])
            .script(ProbeKey::Icmp(a, 3), vec![ttl("10.1.1.1")])
            .script(ProbeKey::Icmp(a, 4), vec![ttl("203.0.113.9")])
            .script(ProbeKey::Icmp(a, 5), vec![reply_from(a, 9.0)])
            .script(ProbeKey::Icmp(a, 6), vec![ttl("203.0.113.77")]);
        let (d, hops) = trace_route(&p, &iface(), a, 1);
        assert_eq!(d.hop, IspHop::Hop("10.1.1.1".parse().unwrap()));
        let roles: Vec<HopRole> = hops.iter().map(|h| h.role).collect();
        assert_eq!(
            roles,
            vec![
                HopRole::Router,
                HopRole::Transit,
                HopRole::Provider,
                HopRole::Transit,
                HopRole::Internet
            ]
        );
        assert_eq!(hops[1].addr, None);
        assert_eq!(hops[1].rtt_ms, None);
        assert_eq!(hops[2].addr.as_deref(), Some("10.1.1.1"));
        assert!(hops.iter().all(|h| h.loss_pct.is_none()));
    }

    #[test]
    fn three_probes_per_hop_give_loss() {
        let a: IpAddr = "1.1.1.1".parse().unwrap();
        let p = FakeProber::new()
            .script(ProbeKey::Icmp(a, 1), vec![ttl("192.168.0.1")])
            .script(ProbeKey::Icmp(a, 2), vec![ttl("10.1.1.1")])
            .script(
                ProbeKey::Icmp(a, 3),
                vec![ttl("203.0.113.9"), ProbeResult::Timeout, ttl("203.0.113.9")],
            )
            .script(ProbeKey::Icmp(a, 4), vec![reply_from(a, 9.0)]);
        let (_, hops) = trace_route(&p, &iface(), a, 3);
        assert_eq!(hops.len(), 4);
        let loss = hops[2].loss_pct.unwrap();
        assert!((loss - 33.333).abs() < 0.01, "{loss}");
        assert_eq!(hops[0].loss_pct, Some(0.0));
        assert_eq!(hops[2].rtt_ms, Some(5.0));
    }

    #[test]
    fn silent_path_stops_early_in_a_detailed_trace_only() {
        let a: IpAddr = "1.1.1.1".parse().unwrap();
        let (_, hops) = trace_route(&FakeProber::new(), &iface(), a, 3);
        assert_eq!(hops.len(), 4, "stops after 4 silent TTLs");
        assert!(hops
            .iter()
            .all(|h| h.addr.is_none() && h.loss_pct == Some(100.0) && h.role == HopRole::Transit));
        // A single-probe discovery trace still walks every TTL.
        let (_, full) = trace_route(&FakeProber::new(), &iface(), a, 1);
        assert_eq!(full.len(), 15);
        // A reply resets the silent run.
        let p = FakeProber::new()
            .script(ProbeKey::Icmp(a, 1), vec![ttl("192.168.0.1")])
            .script(ProbeKey::Icmp(a, 5), vec![ttl("10.1.1.1")]);
        let (_, hops) = trace_route(&p, &iface(), a, 3);
        assert_eq!(hops.len(), 9);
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

    #[test]
    fn route_trace_finds_its_provider_hop_and_detail() {
        let hop = |ttl, role, loss_pct| TraceHop {
            ttl,
            addr: Some(format!("10.0.0.{ttl}")),
            rtt_ms: Some(1.0),
            loss_pct,
            role,
        };
        let discovery = RouteTrace {
            ts_ms: 0,
            hops: vec![
                hop(1, HopRole::Router, None),
                hop(2, HopRole::Provider, None),
                hop(3, HopRole::Transit, None),
            ],
        };
        assert_eq!(discovery.provider_hop().map(|h| h.ttl), Some(2));
        assert!(!discovery.is_detailed());
        let incident = RouteTrace {
            ts_ms: 0,
            hops: vec![hop(1, HopRole::Router, Some(0.0))],
        };
        assert_eq!(incident.provider_hop(), None);
        assert!(incident.is_detailed());
    }
}
