//! The ARP sweep: `SendARP` on a bounded pool of reserved-stack threads (up to
//! `MAX_THREADS`), then the neighbour table.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::mac::is_device_mac;
use super::{ArpResult, LanAccess, Neighbor, ScanError};
use crate::net::iface::{in_lan, IfaceInfo};
use crate::probe::WinApiError;

/// Worker ceiling: one wave for a /24. `SendARP` blocks about 3 s on an address with
/// no device, so 64 workers needed 4 waves (12.7 s) and missed the 6 s goal.
const MAX_THREADS: usize = 256;
/// Every `PROGRESS_EVERY`th probe, a worker runs `on_progress`, which in the app
/// goes through the sink to a Tauri emit (serde, webview dispatch, maybe a log
/// line). That needs more than 64 KiB in a debug build, and an overflow aborts
/// the whole app, monitor included. On Windows `stack_size` only reserves
/// address space (`STACK_SIZE_PARAM_IS_A_RESERVATION`); pages are committed as
/// used, so 256 workers × 256 KiB costs 64 MiB of address space, not memory.
const WORKER_STACK: usize = 256 * 1024;
const PROGRESS_EVERY: usize = 32;

/// Probes every target, then adds reachable neighbour-table entries inside the
/// subnet. One row per MAC (lowest IP wins), sorted by IP. Fails only when every
/// probe returned an OS error.
pub fn sweep(
    lan: &dyn LanAccess,
    iface: &IfaceInfo,
    targets: &[Ipv4Addr],
    threads: usize,
    on_progress: &(dyn Fn(u32, u32) + Sync),
) -> Result<Vec<Neighbor>, ScanError> {
    let total = targets.len();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let found: Mutex<HashMap<Ipv4Addr, [u8; 6]>> = Mutex::new(HashMap::new());
    let errors: Mutex<(usize, Option<WinApiError>)> = Mutex::new((0, None));

    std::thread::scope(|s| {
        let worker = || loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(&ip) = targets.get(i) else { break };
            match lan.resolve(ip, iface.ipv4) {
                ArpResult::Found(mac) => {
                    found.lock().unwrap().insert(ip, mac);
                }
                ArpResult::Absent => {}
                ArpResult::Error(e) => {
                    let mut g = errors.lock().unwrap();
                    g.0 += 1;
                    g.1.get_or_insert(e);
                }
            }
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            if n.is_multiple_of(PROGRESS_EVERY) && n != total {
                on_progress(n as u32, total as u32);
            }
        };
        let mut spawned = 0;
        for _ in 0..threads.clamp(1, MAX_THREADS) {
            let b = std::thread::Builder::new().stack_size(WORKER_STACK);
            if b.spawn_scoped(s, worker).is_err() {
                break;
            }
            spawned += 1;
        }
        // Could not start even one worker: do the sweep here rather than skip it.
        if spawned == 0 {
            worker();
        }
    });
    on_progress(total as u32, total as u32);

    let (error_count, first_error) = errors.into_inner().unwrap();
    if let Some(e) = first_error {
        if error_count == total {
            return Err(ScanError::Arp(e));
        }
    }

    let mut by_ip = found.into_inner().unwrap();
    if let Ok(table) = lan.neighbors() {
        for n in table {
            if n.reachable && in_lan(n.ip, iface) {
                by_ip.entry(n.ip).or_insert(n.mac);
            }
        }
    }

    let mut rows: Vec<Neighbor> = by_ip
        .into_iter()
        .filter(|(_, mac)| is_device_mac(*mac))
        .map(|(ip, mac)| Neighbor { ip, mac })
        .collect();
    rows.sort_by_key(|n| n.ip);
    let mut seen = std::collections::HashSet::new();
    rows.retain(|n| seen.insert(n.mac));
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::fake::FakeLan;
    use std::sync::atomic::AtomicU32;
    use std::time::{Duration, Instant};

    fn ip(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }

    fn run(lan: &FakeLan) -> Result<Vec<Neighbor>, ScanError> {
        let iface = IfaceInfo::test_default();
        let t =
            crate::discover::subnet::targets(&iface, crate::discover::SweepScope::Capped).unwrap();
        sweep(lan, &iface, &t.addrs, 64, &|_, _| {})
    }

    const A: [u8; 6] = [0x28, 0x87, 0xBA, 0x4C, 0x10, 0xA2];
    const B: [u8; 6] = [0x50, 0xA6, 0xD8, 0x00, 0x00, 0x01];
    const C: [u8; 6] = [0x50, 0xA6, 0xD8, 0x00, 0x00, 0x02];
    const D: [u8; 6] = [0x50, 0xA6, 0xD8, 0x00, 0x00, 0x03];

    #[test]
    fn sweep_finds_answering_hosts_and_reachable_neighbour_extras() {
        let lan = FakeLan::default()
            .answer(ip("192.168.0.1"), A)
            .answer(ip("192.168.0.156"), B)
            .neighbor(ip("192.168.0.118"), C, true)
            .neighbor(ip("192.168.0.77"), D, false);
        let got = run(&lan).unwrap();
        let ips: Vec<_> = got.iter().map(|n| n.ip).collect();
        assert_eq!(
            ips,
            vec![ip("192.168.0.1"), ip("192.168.0.118"), ip("192.168.0.156")]
        );
    }

    #[test]
    fn neighbour_entries_outside_the_subnet_or_multicast_are_ignored() {
        let lan = FakeLan::default()
            .neighbor(ip("192.168.1.5"), A, true)
            .neighbor(ip("192.168.0.9"), [0x01, 0x00, 0x5E, 0, 0, 0xFB], true)
            .neighbor(ip("192.168.0.10"), [0xFF; 6], true);
        assert!(run(&lan).unwrap().is_empty());
    }

    #[test]
    fn one_row_per_mac_keeps_the_lowest_ip() {
        let lan = FakeLan::default()
            .answer(ip("192.168.0.50"), A)
            .answer(ip("192.168.0.20"), A)
            .neighbor(ip("192.168.0.10"), A, true);
        let got = run(&lan).unwrap();
        assert_eq!(
            got,
            vec![Neighbor {
                ip: ip("192.168.0.10"),
                mac: A
            }]
        );
    }

    #[test]
    fn sweep_never_runs_more_than_the_ceiling_of_resolves_at_once() {
        let lan = FakeLan::default().delay(Duration::from_millis(50));
        let iface = IfaceInfo::test_default();
        let targets: Vec<Ipv4Addr> = (0..300u32)
            .map(|i| Ipv4Addr::new(192, 168, (i / 250) as u8, (i % 250) as u8 + 1))
            .collect();
        let start = Instant::now();
        sweep(&lan, &iface, &targets, 1000, &|_, _| {}).unwrap();
        assert_eq!(lan.resolve_calls(), 300);
        let peak = lan.max_in_flight();
        assert!(peak <= MAX_THREADS, "{peak}");
        assert!(peak > 64, "the old cap of 64 is gone: {peak}");
        assert!(start.elapsed() < Duration::from_millis(1500));
    }

    #[test]
    fn absent_hosts_are_not_errors_but_all_errors_fail() {
        assert_eq!(run(&FakeLan::default()).unwrap(), Vec::new());
        let iface = IfaceInfo::test_default();
        let t =
            crate::discover::subnet::targets(&iface, crate::discover::SweepScope::Capped).unwrap();
        let mut lan = FakeLan::default();
        for a in &t.addrs {
            lan = lan.error(*a, 87);
        }
        let e = run(&lan).unwrap_err();
        assert_eq!(
            e,
            ScanError::Arp(WinApiError {
                call: "SendARP",
                code: 87
            })
        );
    }

    #[test]
    fn the_progress_callback_has_room_on_a_worker_stack() {
        let iface = IfaceInfo::test_default();
        let t =
            crate::discover::subnet::targets(&iface, crate::discover::SweepScope::Capped).unwrap();
        // More than the old 64 KiB worker stack, as a debug-build emit can use.
        sweep(&FakeLan::default(), &iface, &t.addrs, 8, &|d, _| {
            let buf = [d as u8; 128 * 1024];
            std::hint::black_box(&buf);
        })
        .unwrap();
    }

    #[test]
    fn progress_reaches_the_total() {
        let last = AtomicU32::new(0);
        let calls = AtomicU32::new(0);
        let iface = IfaceInfo::test_default();
        let t =
            crate::discover::subnet::targets(&iface, crate::discover::SweepScope::Capped).unwrap();
        sweep(&FakeLan::default(), &iface, &t.addrs, 8, &|d, total| {
            assert_eq!(total, 253);
            last.fetch_max(d, Ordering::SeqCst);
            calls.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        assert_eq!(last.load(Ordering::SeqCst), 253);
        assert!(calls.load(Ordering::SeqCst) >= 253 / 32);
    }

    #[cfg(all(feature = "live", windows))]
    #[test]
    fn live_sweep_finds_the_gateway_under_6s() {
        use crate::discover::{subnet, win::WinLan, SweepScope};
        let iface = crate::net::iface::current_iface().unwrap();
        let t = subnet::targets(&iface, SweepScope::Capped).unwrap();
        let start = Instant::now();
        let got = sweep(&WinLan, &iface, &t.addrs, MAX_THREADS, &|_, _| {}).unwrap();
        let elapsed = start.elapsed();
        eprintln!(
            "live sweep: {} targets, {} found, {} ms",
            t.addrs.len(),
            got.len(),
            elapsed.as_millis()
        );
        assert!(elapsed < Duration::from_secs(6));
        assert!(got.iter().any(|n| Some(n.ip) == iface.gateway));
    }
}
