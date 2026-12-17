//! Turns a sweep into the writes it implies: who is new, who is the gateway or
//! this PC, and which new private MACs are old devices under a fresh address.
//! Pure functions; nothing here touches the network or the store.

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;

use super::enrich::DeviceFacts;
use super::kind::DeviceKind;
use super::mac::{format_mac, is_private_mac, vendor};
use super::{Neighbor, ScanKind};
use crate::store::KnownDevice;
use crate::store::{DeviceEvent, DeviceUpsert, Rotation, ScanRecord, SweepPlan};

pub struct SweepCtx {
    pub now_ms: i64,
    pub kind: ScanKind,
    pub gateway: Ipv4Addr,
    /// This PC's address and MAC, when the MAC is known.
    pub this_pc: Option<(Ipv4Addr, [u8; 6])>,
    pub sweep_ms: u32,
    pub addresses: u32,
    pub capped_from: Option<u32>,
}

fn event(
    ctx: &SweepCtx,
    kind: &str,
    ip: Option<Ipv4Addr>,
    mac: Option<[u8; 6]>,
    detail: String,
) -> DeviceEvent {
    DeviceEvent {
        ts_ms: ctx.now_ms,
        kind: kind.to_string(),
        ip: ip.map(|i| i.to_string()),
        mac: mac.map(format_mac),
        detail,
    }
}

/// What to write once a sweep has finished.
pub fn plan_sweep(existing: &[KnownDevice], seen: &[Neighbor], ctx: &SweepCtx) -> SweepPlan {
    let mut rows: Vec<Neighbor> = seen.to_vec();
    if let Some((ip, mac)) = ctx.this_pc {
        match rows.iter_mut().find(|n| n.mac == mac) {
            Some(n) => n.ip = ip,
            None => rows.push(Neighbor { ip, mac }),
        }
    }
    let baseline = existing.is_empty();
    let stored: HashSet<[u8; 6]> = existing.iter().map(|d| d.mac).collect();

    let mut upserts = Vec::with_capacity(rows.len());
    let mut new_macs = Vec::new();
    let mut events = Vec::new();
    for n in &rows {
        let is_pc = ctx.this_pc.is_some_and(|(_, m)| m == n.mac);
        let is_gateway = !is_pc && n.ip == ctx.gateway;
        let infra = is_pc || is_gateway;
        let private_mac = is_private_mac(n.mac);
        let vendor = vendor(n.mac).map(str::to_string);
        let insert_new = !baseline && !infra && !stored.contains(&n.mac);
        if insert_new {
            new_macs.push(n.mac);
            let detail = if private_mac {
                "private MAC".to_string()
            } else {
                vendor
                    .clone()
                    .unwrap_or_else(|| "unknown vendor".to_string())
            };
            events.push(event(ctx, "device.joined", Some(n.ip), Some(n.mac), detail));
        }
        upserts.push(DeviceUpsert {
            mac: n.mac,
            ip: n.ip,
            vendor,
            private_mac,
            kind: if is_pc {
                Some(DeviceKind::ThisPc)
            } else if is_gateway {
                Some(DeviceKind::Router)
            } else {
                None
            },
            insert_known: infra,
            insert_new,
        });
    }

    let found = rows.len() as u32;
    events.push(event(
        ctx,
        "scan.complete",
        None,
        None,
        format!(
            "{found} {} {:.1} s",
            if found == 1 { "device" } else { "devices" },
            f64::from(ctx.sweep_ms) / 1000.0
        ),
    ));
    SweepPlan {
        upserts,
        new_macs,
        baseline,
        events,
        scan: ScanRecord {
            ts_ms: ctx.now_ms,
            kind: ctx.kind,
            sweep_ms: ctx.sweep_ms,
            found,
            addresses: ctx.addresses,
            capped_from: ctx.capped_from,
        },
    }
}

/// A new private MAC whose hostname equals (ignoring case) that of exactly one
/// stored private-MAC device with the same vendor that this sweep did not see
/// is that device under a new address. Zero or several candidates, or two new
/// MACs claiming one device, match nothing.
pub fn match_rotations(
    existing: &[KnownDevice],
    seen_macs: &[[u8; 6]],
    new_facts: &[DeviceFacts],
) -> Vec<Rotation> {
    let seen: HashSet<[u8; 6]> = seen_macs.iter().copied().collect();
    let mut claims: Vec<(usize, [u8; 6])> = Vec::new();
    for f in new_facts {
        if !is_private_mac(f.mac) {
            continue;
        }
        let Some(name) = f.hostname.as_deref() else {
            continue;
        };
        let new_vendor = vendor(f.mac);
        let mut candidates = existing.iter().enumerate().filter(|(_, d)| {
            d.private_mac
                && !seen.contains(&d.mac)
                && d.vendor.as_deref() == new_vendor
                && d.hostname
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(name))
        });
        if let (Some((i, _)), None) = (candidates.next(), candidates.next()) {
            claims.push((i, f.mac));
        }
    }
    let mut per_old: HashMap<usize, usize> = HashMap::new();
    for (i, _) in &claims {
        *per_old.entry(*i).or_default() += 1;
    }
    claims
        .into_iter()
        .filter(|(i, _)| per_old[i] == 1)
        .map(|(i, new_mac)| Rotation {
            old_mac: existing[i].mac,
            new_mac,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::enrich::DeviceFacts;
    use crate::discover::kind::DeviceKind;
    use crate::discover::mac::format_mac;
    use crate::discover::{Neighbor, ScanKind};
    use crate::store::KnownDevice;
    use std::net::Ipv4Addr;

    const GW: [u8; 6] = [0x28, 0x87, 0xBA, 0x4C, 0x10, 0xA2];
    const PC: [u8; 6] = [0x50, 0xA6, 0xD8, 0x00, 0x00, 0xEE];

    fn ip(n: u8) -> Ipv4Addr {
        Ipv4Addr::new(192, 168, 0, n)
    }

    fn mac(n: u8) -> [u8; 6] {
        [0x50, 0xA6, 0xD8, 0x00, 0x00, n]
    }

    fn private(n: u8) -> [u8; 6] {
        [0x02, 0x00, 0x00, 0x00, 0x00, n]
    }

    fn seen(mac: [u8; 6], n: u8) -> Neighbor {
        Neighbor { mac, ip: ip(n) }
    }

    fn known(mac: [u8; 6], n: u8, hostname: Option<&str>) -> KnownDevice {
        KnownDevice {
            mac,
            ip: ip(n),
            vendor: None,
            hostname: hostname.map(str::to_string),
            origin: None,
            services: vec![],
            ports: vec![],
            private_mac: mac[0] & 2 != 0,
            last_seen_ms: 0,
            ports_checked_ms: None,
        }
    }

    fn ctx() -> SweepCtx {
        SweepCtx {
            now_ms: 1_700_000_000_000,
            kind: ScanKind::Manual,
            gateway: ip(1),
            this_pc: Some((ip(245), PC)),
            sweep_ms: 2_412,
            addresses: 253,
            capped_from: None,
        }
    }

    fn facts(mac: [u8; 6], hostname: Option<&str>) -> DeviceFacts {
        DeviceFacts {
            mac,
            ip: ip(99),
            hostname: hostname.map(str::to_string),
            origin: None,
            services: vec![],
            open_ports: None,
            kind: DeviceKind::Unknown,
        }
    }

    #[test]
    fn first_scan_of_a_network_is_a_baseline_without_new_devices() {
        let rows: Vec<Neighbor> = (1..=5).map(|n| seen(mac(n), n)).collect();
        let plan = plan_sweep(&[], &rows, &ctx());
        assert!(plan.baseline);
        assert!(plan.upserts.iter().all(|u| !u.insert_new));
        assert!(plan.new_macs.is_empty());
        assert!(plan.events.iter().all(|e| e.kind != "device.joined"));
    }

    #[test]
    fn a_new_mac_after_the_baseline_is_new_and_logged_as_joined() {
        let existing = [known(mac(2), 2, None)];
        let rows = [seen(mac(2), 2), seen(mac(3), 3), seen(private(4), 4)];
        let plan = plan_sweep(&existing, &rows, &ctx());
        assert!(!plan.baseline);
        assert_eq!(plan.new_macs, vec![mac(3), private(4)]);
        let new: Vec<_> = plan
            .upserts
            .iter()
            .filter(|u| u.insert_new)
            .map(|u| u.mac)
            .collect();
        assert_eq!(new, plan.new_macs);
        let joined: Vec<_> = plan
            .events
            .iter()
            .filter(|e| e.kind == "device.joined")
            .collect();
        assert_eq!(joined.len(), 2);
        assert_eq!(joined[0].mac.as_deref(), Some(format_mac(mac(3)).as_str()));
        assert_eq!(joined[0].ip.as_deref(), Some("192.168.0.3"));
        assert_ne!(joined[0].detail, "private MAC");
        assert_eq!(joined[1].detail, "private MAC");
    }

    #[test]
    fn gateway_and_this_pc_are_known_and_never_new() {
        let existing = [known(mac(2), 2, None)];
        let rows = [seen(GW, 1), seen(mac(2), 2)];
        let plan = plan_sweep(&existing, &rows, &ctx());
        let by = |m| plan.upserts.iter().find(|u| u.mac == m).unwrap();
        let gw = by(GW);
        assert!(gw.insert_known && !gw.insert_new);
        assert_eq!(gw.kind, Some(DeviceKind::Router));
        let pc = by(PC);
        assert!(pc.insert_known && !pc.insert_new);
        assert_eq!(pc.kind, Some(DeviceKind::ThisPc));
        assert_eq!(pc.ip, ip(245));
        assert!(plan.new_macs.is_empty());
        assert!(plan.events.iter().all(|e| e.kind != "device.joined"));
    }

    #[test]
    fn this_pc_is_left_out_when_its_mac_is_unknown() {
        let mut c = ctx();
        c.this_pc = None;
        let plan = plan_sweep(&[known(mac(2), 2, None)], &[seen(mac(2), 2)], &c);
        assert_eq!(plan.upserts.len(), 1);
        assert_eq!(plan.scan.found, 1);
    }

    #[test]
    fn scan_complete_event_and_record_carry_the_counts() {
        let existing = [known(mac(2), 2, None)];
        let plan = plan_sweep(&existing, &[seen(mac(2), 2), seen(mac(3), 3)], &ctx());
        // two devices plus this PC
        let done = plan
            .events
            .iter()
            .find(|e| e.kind == "scan.complete")
            .unwrap();
        assert_eq!(done.detail, "3 devices 2.4 s");
        assert_eq!(plan.scan.found, 3);
        assert_eq!(plan.scan.sweep_ms, 2_412);
        assert_eq!(plan.scan.addresses, 253);
        assert_eq!(plan.scan.ts_ms, 1_700_000_000_000);
        assert_eq!(plan.scan.kind, ScanKind::Manual);
    }

    #[test]
    fn scan_complete_says_device_for_one() {
        let mut c = ctx();
        c.this_pc = None;
        let plan = plan_sweep(&[], &[seen(mac(2), 2)], &c);
        let done = plan
            .events
            .iter()
            .find(|e| e.kind == "scan.complete")
            .unwrap();
        assert_eq!(done.detail, "1 device 2.4 s");
    }

    #[test]
    fn a_unique_hostname_match_is_a_rotation() {
        let existing = [known(private(7), 50, Some("pixel-7"))];
        let got = match_rotations(
            &existing,
            &[private(8)],
            &[facts(private(8), Some("Pixel-7"))],
        );
        assert_eq!(
            got,
            vec![Rotation {
                old_mac: private(7),
                new_mac: private(8)
            }]
        );
    }

    #[test]
    fn two_candidates_for_a_rotation_match_neither() {
        let existing = [
            known(private(7), 50, Some("pixel-7")),
            known(private(9), 51, Some("PIXEL-7")),
        ];
        let got = match_rotations(
            &existing,
            &[private(8)],
            &[facts(private(8), Some("pixel-7"))],
        );
        assert!(got.is_empty());
    }

    #[test]
    fn a_candidate_seen_in_this_sweep_is_not_a_rotation() {
        let existing = [known(private(7), 50, Some("pixel-7"))];
        let got = match_rotations(
            &existing,
            &[private(7), private(8)],
            &[facts(private(8), Some("pixel-7"))],
        );
        assert!(got.is_empty());
    }

    #[test]
    fn rotation_needs_private_macs_and_the_same_vendor() {
        let mut with_vendor = known(private(7), 50, Some("pixel-7"));
        with_vendor.vendor = Some("Acme".into());
        let real = known(mac(7), 50, Some("pixel-7"));
        let got = match_rotations(
            &[with_vendor, real],
            &[private(8)],
            &[facts(private(8), Some("pixel-7"))],
        );
        assert!(got.is_empty());
        // a non-private new MAC never rotates
        let existing = [known(private(7), 50, Some("pixel-7"))];
        let got = match_rotations(&existing, &[mac(8)], &[facts(mac(8), Some("pixel-7"))]);
        assert!(got.is_empty());
        // nor does a new MAC without a name
        let got = match_rotations(&existing, &[private(8)], &[facts(private(8), None)]);
        assert!(got.is_empty());
    }

    #[test]
    fn two_new_macs_claiming_one_old_device_match_neither() {
        let existing = [known(private(7), 50, Some("pixel-7"))];
        let got = match_rotations(
            &existing,
            &[private(8), private(9)],
            &[
                facts(private(8), Some("pixel-7")),
                facts(private(9), Some("pixel-7")),
            ],
        );
        assert!(got.is_empty());
    }
}
