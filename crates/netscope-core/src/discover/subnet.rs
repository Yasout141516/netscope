//! Which addresses a sweep probes.

use std::net::Ipv4Addr;

use super::{ScanError, SweepScope};
use crate::net::iface::IfaceInfo;

/// Capped sweeps cover the /22 around this PC.
const CAP_PREFIX: u8 = 22;
/// Full sweeps refuse anything larger than a /20.
const FULL_MIN_PREFIX: u8 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Targets {
    pub addrs: Vec<Ipv4Addr>,
    /// Host count of the whole subnet when the sweep was cut to a /22.
    pub capped_from: Option<u32>,
}

fn mask(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - u32::from(prefix))
    }
}

pub fn targets(iface: &IfaceInfo, scope: SweepScope) -> Result<Targets, ScanError> {
    let gateway = iface.gateway.ok_or(ScanError::NoGateway)?;
    let own = u32::from(iface.ipv4);
    let p = iface.prefix_len.min(32);
    let hosts = ((1u64 << (32 - u32::from(p))).saturating_sub(2)).min(u64::from(u32::MAX)) as u32;

    let collect = |prefix: u8| -> Vec<Ipv4Addr> {
        let net = own & mask(prefix);
        let bcast = net | !mask(prefix);
        (net + 1..bcast)
            .filter(|a| *a != own)
            .map(Ipv4Addr::from)
            .collect()
    };

    match p {
        32 => Ok(Targets {
            addrs: Vec::new(),
            capped_from: None,
        }),
        31 => Ok(Targets {
            addrs: vec![Ipv4Addr::from(own ^ 1)],
            capped_from: None,
        }),
        _ if p >= CAP_PREFIX => Ok(Targets {
            addrs: collect(p),
            capped_from: None,
        }),
        _ if scope == SweepScope::Full => {
            if p < FULL_MIN_PREFIX {
                Err(ScanError::TooLarge { addresses: hosts })
            } else {
                Ok(Targets {
                    addrs: collect(p),
                    capped_from: None,
                })
            }
        }
        _ => {
            let mut addrs = collect(CAP_PREFIX);
            if !addrs.contains(&gateway) && gateway != iface.ipv4 {
                addrs.push(gateway);
            }
            Ok(Targets {
                addrs,
                capped_from: Some(hosts),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(ip: &str, prefix: u8, gw: Option<&str>) -> IfaceInfo {
        IfaceInfo {
            ipv4: ip.parse().unwrap(),
            prefix_len: prefix,
            gateway: gw.map(|g| g.parse().unwrap()),
            ..IfaceInfo::test_default()
        }
    }

    #[test]
    fn slash_24_targets_skip_network_broadcast_and_self() {
        let t = targets(&IfaceInfo::test_default(), SweepScope::Capped).unwrap();
        assert_eq!(t.addrs.len(), 253);
        for bad in ["192.168.0.0", "192.168.0.255", "192.168.0.245"] {
            assert!(!t.addrs.contains(&bad.parse().unwrap()), "{bad}");
        }
        assert_eq!(t.capped_from, None);
    }

    #[test]
    fn slash_16_is_capped_to_the_22_around_this_pc() {
        let t = targets(
            &iface("10.0.200.9", 16, Some("10.0.200.1")),
            SweepScope::Capped,
        )
        .unwrap();
        assert_eq!(t.addrs.len(), 1021);
        let lo = u32::from(Ipv4Addr::new(10, 0, 200, 0));
        assert!(t
            .addrs
            .iter()
            .all(|a| (lo..lo + 1024).contains(&u32::from(*a))));
        assert_eq!(t.capped_from, Some(65534));
    }

    #[test]
    fn capped_window_still_includes_the_gateway() {
        let t = targets(
            &iface("10.0.200.9", 16, Some("10.0.0.1")),
            SweepScope::Capped,
        )
        .unwrap();
        assert!(t.addrs.contains(&"10.0.0.1".parse().unwrap()));
        assert_eq!(t.addrs.len(), 1022);
    }

    #[test]
    fn full_scope_allows_up_to_slash_20_and_refuses_larger() {
        let t = targets(&iface("10.0.0.9", 20, Some("10.0.0.1")), SweepScope::Full).unwrap();
        assert_eq!(t.addrs.len(), 4093);
        assert_eq!(t.capped_from, None);
        let e = targets(&iface("10.0.0.9", 19, Some("10.0.0.1")), SweepScope::Full).unwrap_err();
        assert_eq!(e, ScanError::TooLarge { addresses: 8190 });
    }

    #[test]
    fn slash_32_has_no_targets_and_no_gateway_is_an_error() {
        let t = targets(&iface("10.0.0.9", 32, Some("10.0.0.1")), SweepScope::Capped).unwrap();
        assert!(t.addrs.is_empty());
        let e = targets(&iface("10.0.0.9", 24, None), SweepScope::Capped).unwrap_err();
        assert_eq!(e, ScanError::NoGateway);
    }

    #[test]
    fn slash_31_targets_the_other_address() {
        let t = targets(&iface("10.0.0.9", 31, Some("10.0.0.8")), SweepScope::Capped).unwrap();
        assert_eq!(t.addrs, vec!["10.0.0.8".parse::<Ipv4Addr>().unwrap()]);
    }
}
