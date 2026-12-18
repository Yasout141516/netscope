//! The two-phase device scan: sweep and store the devices, then identify them.
//! Blocking; the caller runs it on a worker thread. Logs nothing itself.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::enrich::{enrich, DeviceFacts, EnrichConfig, EnrichTarget};
use super::mac::{format_mac, is_private_mac};
use super::ports::PortProbe;
use super::reconcile::{joined_event, match_rotations, plan_sweep, SweepCtx};
use super::subnet::targets;
use super::sweep::sweep;
use super::{ArpResult, LanAccess, NameSource, ScanError, ScanKind, SweepScope};
use crate::monitor::IfaceSource;
use crate::net::iface::IfaceInfo;
use crate::store::KnownDevice;
use crate::store::{DeviceEvent, Rotation, SweepPlan};

/// Ports are re-checked once a device's last check is this old.
const PORTS_DUE_MS: i64 = 24 * 3_600_000;

pub struct ScanDeps {
    pub lan: Arc<dyn LanAccess>,
    pub names: Arc<dyn NameSource>,
    pub ports: Arc<dyn PortProbe>,
    pub iface: Arc<dyn IfaceSource>,
}

pub struct ScanConfig {
    pub arp_threads: usize,
    pub mdns_window: Duration,
    pub enrich: EnrichConfig,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            arp_threads: 256,
            mdns_window: Duration::from_secs(5),
            enrich: EnrichConfig::default(),
        }
    }
}

pub struct ScanRequest {
    pub kind: ScanKind,
    pub scope: SweepScope,
    pub now_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum ScanPhase {
    Sweep,
    Identify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ScanProgress {
    /// The scan this is the progress of: the UI shows only its own.
    pub kind: ScanKind,
    pub phase: ScanPhase,
    pub done: u32,
    pub total: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct NewDevice {
    pub mac: String,
    pub ip: String,
    pub vendor: Option<String>,
    pub hostname: Option<String>,
    pub private_mac: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ScanReport {
    pub found: u32,
    pub new_devices: Vec<NewDevice>,
    pub baseline: bool,
    pub sweep_ms: u32,
    pub total_ms: u32,
    pub addresses: u32,
    pub capped_from: Option<u32>,
}

/// Where a scan reports to and writes through. Implementations may be called
/// from several threads.
pub trait ScanSink: Sync {
    /// False once the scan may no longer run: the network changed, or it is
    /// no longer one the user lets NetScope scan. Checked before every phase
    /// that puts traffic on the wire and before every write.
    fn still_current(&self) -> bool;
    fn progress(&self, p: ScanProgress);
    fn apply_sweep(&self, plan: &SweepPlan);
    fn apply_facts(
        &self,
        facts: Vec<DeviceFacts>,
        rotations: Vec<Rotation>,
        events: Vec<DeviceEvent>,
    );
}

/// Forwards progress for one phase, never going backwards: worker threads can
/// finish out of order. The closing `total/total` always gets through once.
struct Monotonic<'a> {
    kind: ScanKind,
    phase: ScanPhase,
    sink: &'a dyn ScanSink,
    /// The highest `done` sent so far, and whether `total/total` was sent.
    state: Mutex<(Option<u32>, bool)>,
}

impl<'a> Monotonic<'a> {
    fn new(kind: ScanKind, phase: ScanPhase, sink: &'a dyn ScanSink) -> Self {
        Self {
            kind,
            phase,
            sink,
            state: Mutex::new((None, false)),
        }
    }

    fn send(&self, done: u32, total: u32) {
        // Held across the call so two threads cannot deliver out of order.
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let (last, closed) = &mut *state;
        let forward = last.is_none_or(|l| done > l) || (done == total && !*closed);
        if !forward {
            return;
        }
        if done == total {
            *closed = true;
        }
        *last = Some(last.map_or(done, |l| l.max(done)));
        self.sink.progress(ScanProgress {
            kind: self.kind,
            phase: self.phase,
            done,
            total,
        });
    }
}

/// The checks that come before any network traffic.
fn current_iface(deps: &ScanDeps) -> Result<(IfaceInfo, Ipv4Addr), ScanError> {
    let iface = deps.iface.current().map_err(|_| ScanError::NoInterface)?;
    if iface.is_vpn {
        return Err(ScanError::Vpn);
    }
    let gateway = iface.gateway.ok_or(ScanError::NoGateway)?;
    Ok((iface, gateway))
}

/// `NetworkChanged` once the sink says the scan may no longer run.
fn ensure_current(sink: &dyn ScanSink) -> Result<(), ScanError> {
    if sink.still_current() {
        Ok(())
    } else {
        Err(ScanError::NetworkChanged)
    }
}

fn is_due(d: &KnownDevice, now_ms: i64) -> bool {
    d.ports_checked_ms
        .is_none_or(|t| now_ms.saturating_sub(t) >= PORTS_DUE_MS)
}

fn enrich_targets(
    plan: &SweepPlan,
    existing: &[KnownDevice],
    gateway: Ipv4Addr,
    this_pc_mac: Option<[u8; 6]>,
    req: &ScanRequest,
) -> Vec<EnrichTarget> {
    let stored: HashMap<[u8; 6], &KnownDevice> = existing.iter().map(|d| (d.mac, d)).collect();
    plan.upserts
        .iter()
        .filter_map(|u| {
            let prior = stored.get(&u.mac).copied();
            let is_new = prior.is_none();
            let due = prior.is_none_or(|d| is_due(d, req.now_ms));
            let (names, ports) = match req.kind {
                ScanKind::Manual => (true, true),
                ScanKind::Join => (true, is_new || due),
                ScanKind::Light => (is_new, is_new || due),
            };
            (names || ports).then(|| EnrichTarget {
                mac: u.mac,
                ip: u.ip,
                vendor: u.vendor.clone(),
                private_mac: u.private_mac,
                is_gateway: u.ip == gateway && this_pc_mac != Some(u.mac),
                is_this_pc: this_pc_mac == Some(u.mac),
                names,
                ports,
                prior_hostname: prior.and_then(|d| d.hostname.clone()),
                prior_origin: prior.and_then(|d| d.origin),
                prior_services: prior.map(|d| d.services.clone()).unwrap_or_default(),
                prior_ports: prior.map(|d| d.ports.clone()).unwrap_or_default(),
            })
        })
        .collect()
}

pub fn run_scan(
    deps: &ScanDeps,
    cfg: &ScanConfig,
    req: &ScanRequest,
    existing: &[KnownDevice],
    sink: &dyn ScanSink,
) -> Result<ScanReport, ScanError> {
    let started = Instant::now();
    let (iface, gateway) = current_iface(deps)?;
    let target_set = targets(&iface, req.scope)?;
    let this_pc = deps.lan.own_mac().map(|m| (iface.ipv4, m));
    let browse_with_sweep = matches!(req.kind, ScanKind::Manual | ScanKind::Join);

    // Phase 1: sweep and store the devices, with mDNS listening alongside.
    ensure_current(sink)?;
    let (plan, mut mdns) = std::thread::scope(|s| -> Result<_, ScanError> {
        let mdns = browse_with_sweep
            .then(|| s.spawn(|| deps.names.mdns_browse(iface.ipv4, cfg.mdns_window)));
        let progress = Monotonic::new(req.kind, ScanPhase::Sweep, sink);
        let seen = sweep(
            &*deps.lan,
            &iface,
            &target_set.addrs,
            cfg.arp_threads,
            &|d, t| progress.send(d, t),
        )?;
        let sweep_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let plan = plan_sweep(
            existing,
            &seen,
            &SweepCtx {
                now_ms: req.now_ms,
                kind: req.kind,
                gateway,
                this_pc,
                sweep_ms,
                addresses: target_set.addrs.len() as u32,
                capped_from: target_set.capped_from,
            },
        );
        ensure_current(sink)?;
        sink.apply_sweep(&plan);
        let mdns = match mdns {
            Some(h) => h.join().unwrap_or_default(),
            None => Vec::new(),
        };
        Ok((plan, mdns))
    })?;
    let new_macs = plan.new_macs();

    // Phase 2: names and ports.
    if req.kind == ScanKind::Light && !new_macs.is_empty() {
        ensure_current(sink)?;
        mdns = deps.names.mdns_browse(iface.ipv4, cfg.mdns_window);
    }
    let enrich_set = enrich_targets(&plan, existing, gateway, this_pc.map(|p| p.1), req);
    let progress = Monotonic::new(req.kind, ScanPhase::Identify, sink);
    ensure_current(sink)?;
    let facts = enrich(
        &*deps.names,
        &*deps.ports,
        gateway,
        &enrich_set,
        &mdns,
        &cfg.enrich,
        &|d, t| progress.send(d, t),
    );

    let seen_macs: Vec<[u8; 6]> = plan.upserts.iter().map(|u| u.mac).collect();
    let new_facts: Vec<DeviceFacts> = facts
        .iter()
        .filter(|f| new_macs.contains(&f.mac))
        .cloned()
        .collect();
    let rotations = match_rotations(existing, &seen_macs, &new_facts);

    // A rotation is an old device under a new address, not one that joined.
    let rotated = |m: [u8; 6]| rotations.iter().any(|r| r.new_mac == m);
    let mut events: Vec<DeviceEvent> = plan
        .upserts
        .iter()
        .filter(|u| u.insert_new && !rotated(u.mac))
        .map(|u| joined_event(req.now_ms, u))
        .collect();
    for f in &new_facts {
        let e = |kind: &str, detail: &str| DeviceEvent {
            ts_ms: req.now_ms,
            kind: kind.to_string(),
            ip: Some(f.ip.to_string()),
            mac: Some(format_mac(f.mac)),
            detail: detail.to_string(),
        };
        if rotated(f.mac) {
            events.push(e("device.seen", "matched by hostname"));
        } else if f.hostname.is_none() && f.open_ports.as_ref().is_none_or(|p| p.is_empty()) {
            events.push(e("name.unknown", "no hostname, no open ports"));
        }
    }

    ensure_current(sink)?;
    let hostnames: HashMap<[u8; 6], Option<String>> = new_facts
        .iter()
        .map(|f| (f.mac, f.hostname.clone()))
        .collect();
    sink.apply_facts(facts, rotations.clone(), events);

    let new_devices = plan
        .upserts
        .iter()
        .filter(|u| u.insert_new && !rotated(u.mac))
        .map(|u| NewDevice {
            mac: format_mac(u.mac),
            ip: u.ip.to_string(),
            vendor: u.vendor.clone(),
            hostname: hostnames.get(&u.mac).cloned().flatten(),
            private_mac: u.private_mac,
        })
        .collect();
    Ok(ScanReport {
        found: plan.scan.found,
        new_devices,
        baseline: plan.baseline,
        sweep_ms: plan.scan.sweep_ms,
        total_ms: started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
        addresses: plan.scan.addresses,
        capped_from: plan.scan.capped_from,
    })
}

/// Whether `target` is still the device at its stored address. This PC is
/// checked against the interface's own address; anything else by ARP.
fn still_at_its_address(
    deps: &ScanDeps,
    iface: &IfaceInfo,
    target: &KnownDevice,
    is_this_pc: bool,
) -> Result<(), ScanError> {
    if is_this_pc {
        return if target.ip == iface.ipv4 {
            Ok(())
        } else {
            Err(ScanError::NotAnswering)
        };
    }
    match deps.lan.resolve(target.ip, iface.ipv4) {
        ArpResult::Found(mac) if mac == target.mac => Ok(()),
        ArpResult::Found(_) | ArpResult::Absent => Err(ScanError::NotAnswering),
        ArpResult::Error(e) => Err(ScanError::Arp(e)),
    }
}

/// Names, mDNS and ports for one device, on demand. Applies the result.
/// Refuses, writing nothing, unless the device still answers at its stored
/// address: its address may since have gone to another device.
pub fn run_identify(
    deps: &ScanDeps,
    cfg: &ScanConfig,
    target: &KnownDevice,
    sink: &dyn ScanSink,
) -> Result<DeviceFacts, ScanError> {
    let (iface, gateway) = current_iface(deps)?;
    let is_this_pc = deps.lan.own_mac() == Some(target.mac);
    ensure_current(sink)?;
    still_at_its_address(deps, &iface, target, is_this_pc)?;
    ensure_current(sink)?;
    let mdns = deps.names.mdns_browse(iface.ipv4, cfg.mdns_window);
    ensure_current(sink)?;
    let one = [EnrichTarget {
        mac: target.mac,
        ip: target.ip,
        vendor: target.vendor.clone(),
        private_mac: is_private_mac(target.mac),
        is_gateway: target.ip == gateway && !is_this_pc,
        is_this_pc,
        names: true,
        ports: true,
        prior_hostname: target.hostname.clone(),
        prior_origin: target.origin,
        prior_services: target.services.clone(),
        prior_ports: target.ports.clone(),
    }];
    let facts = enrich(
        &*deps.names,
        &*deps.ports,
        gateway,
        &one,
        &mdns,
        &cfg.enrich,
        &|_, _| {},
    )
    .pop()
    .expect("one target gives one result");
    ensure_current(sink)?;
    sink.apply_facts(vec![facts.clone()], Vec::new(), Vec::new());
    Ok(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::fake::{ip, mac, private, FakeLan, FakeNames, FakePorts, GW};
    use crate::discover::mac::format_mac;
    use crate::discover::ports::PORTS;
    use crate::discover::MdnsHost;
    use crate::monitor::test_support::{home_iface, FakeIface};
    use crate::net::iface::IfaceInfo;
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::Instant;

    const NOW: i64 = 1_700_000_000_000;
    const HOUR: i64 = 3_600_000;

    /// Seen an hour ago, with its vendor and when its ports were checked.
    fn known(mac: [u8; 6], n: u8, hostname: Option<&str>, checked: Option<i64>) -> KnownDevice {
        KnownDevice {
            vendor: crate::discover::mac::vendor(mac).map(str::to_string),
            last_seen_ms: NOW - HOUR,
            ports_checked_ms: checked,
            ..crate::discover::fake::known(mac, n, hostname)
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    enum Call {
        Progress(ScanProgress),
        Sweep(SweepPlan),
        Facts(Vec<DeviceFacts>, Vec<Rotation>, Vec<DeviceEvent>),
    }

    /// Logs every call in order. `current_for` is how many `still_current`
    /// checks answer yes before the network "changes"; with `change_on_sweep`
    /// it changes as soon as the sweep is applied.
    struct RecordingSink {
        log: Mutex<Vec<Call>>,
        current_for: AtomicUsize,
        change_on_sweep: bool,
    }

    impl RecordingSink {
        fn new() -> Self {
            Self::changing_after(usize::MAX)
        }
        fn changing_after(n: usize) -> Self {
            Self {
                log: Mutex::default(),
                current_for: AtomicUsize::new(n),
                change_on_sweep: false,
            }
        }
        fn changing_on_sweep() -> Self {
            Self {
                change_on_sweep: true,
                ..Self::new()
            }
        }
        fn calls(&self) -> Vec<Call> {
            self.log.lock().unwrap().clone()
        }
        fn plan(&self) -> SweepPlan {
            self.calls()
                .into_iter()
                .find_map(|c| match c {
                    Call::Sweep(p) => Some(p),
                    _ => None,
                })
                .expect("apply_sweep was called")
        }
        fn applied_facts(&self) -> (Vec<DeviceFacts>, Vec<Rotation>, Vec<DeviceEvent>) {
            self.calls()
                .into_iter()
                .find_map(|c| match c {
                    Call::Facts(f, r, e) => Some((f, r, e)),
                    _ => None,
                })
                .expect("apply_facts was called")
        }
        fn wrote(&self) -> bool {
            self.calls()
                .iter()
                .any(|c| matches!(c, Call::Sweep(_) | Call::Facts(..)))
        }
    }

    impl ScanSink for RecordingSink {
        fn still_current(&self) -> bool {
            if self.change_on_sweep && self.calls().iter().any(|c| matches!(c, Call::Sweep(_))) {
                return false;
            }
            self.current_for
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        }
        fn progress(&self, p: ScanProgress) {
            self.log.lock().unwrap().push(Call::Progress(p));
        }
        fn apply_sweep(&self, plan: &SweepPlan) {
            self.log.lock().unwrap().push(Call::Sweep(plan.clone()));
        }
        fn apply_facts(
            &self,
            facts: Vec<DeviceFacts>,
            rotations: Vec<Rotation>,
            events: Vec<DeviceEvent>,
        ) {
            self.log
                .lock()
                .unwrap()
                .push(Call::Facts(facts, rotations, events));
        }
    }

    struct Fixture {
        lan: Arc<FakeLan>,
        names: Arc<FakeNames>,
        ports: Arc<FakePorts>,
        iface: FakeIface,
    }

    impl Fixture {
        fn new(lan: FakeLan, names: FakeNames, ports: FakePorts) -> Self {
            Self {
                lan: Arc::new(lan),
                names: Arc::new(names),
                ports: Arc::new(ports),
                iface: FakeIface::new(home_iface()),
            }
        }
        fn deps(&self) -> ScanDeps {
            ScanDeps {
                lan: self.lan.clone(),
                names: self.names.clone(),
                ports: self.ports.clone(),
                iface: Arc::new(self.iface.clone()),
            }
        }
        fn run(
            &self,
            kind: ScanKind,
            existing: &[KnownDevice],
            sink: &RecordingSink,
        ) -> Result<ScanReport, ScanError> {
            run_scan(&self.deps(), &cfg(), &req(kind), existing, sink)
        }
    }

    fn cfg() -> ScanConfig {
        ScanConfig {
            mdns_window: Duration::from_millis(50),
            ..ScanConfig::default()
        }
    }

    fn req(kind: ScanKind) -> ScanRequest {
        ScanRequest {
            kind,
            scope: SweepScope::Capped,
            now_ms: NOW,
        }
    }

    fn lan_with(macs: &[([u8; 6], u8)]) -> FakeLan {
        macs.iter()
            .fold(FakeLan::default(), |l, (m, n)| l.answer(ip(*n), *m))
    }

    fn fresh() -> Option<i64> {
        Some(NOW - HOUR)
    }

    #[test]
    fn first_scan_is_a_baseline_with_no_new_devices() {
        let lan = lan_with(&[(GW, 1), (mac(2), 2), (mac(3), 3), (mac(4), 4)]);
        let f = Fixture::new(lan, FakeNames::default(), FakePorts::default());
        let sink = RecordingSink::new();
        let r = f.run(ScanKind::Join, &[], &sink).unwrap();
        assert!(r.baseline);
        assert!(r.new_devices.is_empty());
        assert_eq!(r.found, 4);
        let plan = sink.plan();
        assert!(plan.upserts.iter().all(|u| !u.insert_new));
        assert!(plan.events.iter().all(|e| e.kind != "device.joined"));
    }

    #[test]
    fn a_new_device_after_the_baseline_is_reported_with_its_name() {
        let lan = lan_with(&[(GW, 1), (mac(2), 2), (mac(3), 3)]);
        let names = FakeNames::default().rdns(ip(3), "printer");
        let f = Fixture::new(lan, names, FakePorts::default());
        let existing = [known(GW, 1, None, fresh()), known(mac(2), 2, None, fresh())];
        let sink = RecordingSink::new();
        let r = f.run(ScanKind::Light, &existing, &sink).unwrap();
        assert!(!r.baseline);
        assert_eq!(r.new_devices.len(), 1);
        let n = &r.new_devices[0];
        assert_eq!(n.mac, format_mac(mac(3)));
        assert_eq!(n.ip, "192.168.0.3");
        assert_eq!(n.hostname.as_deref(), Some("printer"));
        assert!(!n.private_mac);
        // logged once, with the facts, once rotations are known
        assert!(sink.plan().events.iter().all(|e| e.kind != "device.joined"));
        let (_, _, events) = sink.applied_facts();
        let joined: Vec<_> = events
            .iter()
            .filter(|e| e.kind == "device.joined")
            .collect();
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].mac.as_deref(), Some(format_mac(mac(3)).as_str()));
        assert_eq!(joined[0].ip.as_deref(), Some("192.168.0.3"));
    }

    #[test]
    fn gateway_and_this_pc_are_never_new() {
        let pc = mac(200);
        let lan = lan_with(&[(GW, 1), (mac(2), 2)]).own(pc);
        let f = Fixture::new(lan, FakeNames::default(), FakePorts::default());
        let sink = RecordingSink::new();
        // an existing network whose gateway and this PC have not been stored yet
        let r = f
            .run(ScanKind::Light, &[known(mac(2), 2, None, fresh())], &sink)
            .unwrap();
        assert!(r.new_devices.is_empty());
        let plan = sink.plan();
        assert_eq!(plan.upserts.len(), 3);
        assert!(plan.upserts.iter().any(|u| u.mac == pc && u.insert_known));
        assert!(plan.new_macs().is_empty());
    }

    #[test]
    fn this_pc_is_not_added_without_its_mac() {
        let lan = lan_with(&[(GW, 1)]);
        let f = Fixture::new(lan, FakeNames::default(), FakePorts::default());
        let sink = RecordingSink::new();
        let r = f.run(ScanKind::Join, &[], &sink).unwrap();
        assert_eq!(r.found, 1);
    }

    #[test]
    fn rotated_private_mac_keeps_the_name_and_does_not_notify() {
        let lan = lan_with(&[(GW, 1), (private(8), 60)]);
        let names = FakeNames::default().rdns(ip(60), "Pixel-7");
        let f = Fixture::new(lan, names, FakePorts::default());
        let existing = [
            known(GW, 1, None, fresh()),
            known(private(7), 50, Some("pixel-7"), fresh()),
        ];
        let sink = RecordingSink::new();
        let r = f.run(ScanKind::Light, &existing, &sink).unwrap();
        assert!(r.new_devices.is_empty());
        let (_, rotations, events) = sink.applied_facts();
        assert_eq!(
            rotations,
            vec![Rotation {
                old_mac: private(7),
                new_mac: private(8)
            }]
        );
        let seen: Vec<_> = events.iter().filter(|e| e.kind == "device.seen").collect();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].detail, "matched by hostname");
        assert!(events.iter().all(|e| e.kind != "name.unknown"));
        // a rotation is not a device that joined
        assert!(events.iter().all(|e| e.kind != "device.joined"));
        assert!(sink.plan().events.iter().all(|e| e.kind != "device.joined"));
    }

    #[test]
    fn a_new_device_with_no_name_and_no_ports_is_logged_as_unknown() {
        let lan = lan_with(&[(GW, 1), (mac(3), 3)]);
        let f = Fixture::new(lan, FakeNames::default(), FakePorts::default());
        let existing = [known(GW, 1, None, fresh())];
        let sink = RecordingSink::new();
        f.run(ScanKind::Join, &existing, &sink).unwrap();
        let (_, _, events) = sink.applied_facts();
        let unknown: Vec<_> = events.iter().filter(|e| e.kind == "name.unknown").collect();
        assert_eq!(unknown.len(), 1);
        assert_eq!(unknown[0].detail, "no hostname, no open ports");
        assert_eq!(unknown[0].ip.as_deref(), Some("192.168.0.3"));
    }

    #[test]
    fn manual_probes_every_device_join_only_new_and_due() {
        let macs = [(GW, 1), (mac(2), 2), (mac(3), 3), (mac(4), 4)];
        // GW and 2 were checked an hour ago, 3 never, 4 is new
        let existing = [
            known(GW, 1, None, fresh()),
            known(mac(2), 2, None, fresh()),
            known(mac(3), 3, None, None),
        ];
        let probes = |kind| {
            let f = Fixture::new(lan_with(&macs), FakeNames::default(), FakePorts::default());
            f.run(kind, &existing, &RecordingSink::new()).unwrap();
            f.ports.calls()
        };
        assert_eq!(probes(ScanKind::Manual), 4 * PORTS.len());
        assert_eq!(probes(ScanKind::Join), 2 * PORTS.len());
        assert_eq!(probes(ScanKind::Light), 2 * PORTS.len());
    }

    #[test]
    fn a_device_is_due_for_ports_after_a_day() {
        let day = 24 * HOUR;
        let existing = [
            known(GW, 1, None, Some(NOW - day)),
            known(mac(2), 2, None, Some(NOW - day + 1)),
        ];
        let f = Fixture::new(
            lan_with(&[(GW, 1), (mac(2), 2)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        f.run(ScanKind::Join, &existing, &RecordingSink::new())
            .unwrap();
        assert_eq!(f.ports.calls(), PORTS.len());
    }

    #[test]
    fn join_names_every_device_but_light_only_new_ones() {
        let macs = [(GW, 1), (mac(2), 2), (mac(3), 3)];
        let existing = [
            known(GW, 1, None, fresh()),
            known(mac(2), 2, None, fresh()),
            known(mac(3), 3, None, fresh()),
        ];
        let f = Fixture::new(lan_with(&macs), FakeNames::default(), FakePorts::default());
        f.run(ScanKind::Join, &existing, &RecordingSink::new())
            .unwrap();
        assert_eq!(f.names.rdns_calls(), 3);
        assert_eq!(f.names.mdns_calls(), 1);
    }

    #[test]
    fn light_names_only_new_devices_and_browses_mdns_only_if_any() {
        let existing = [known(GW, 1, None, fresh()), known(mac(2), 2, None, fresh())];
        // nothing new: no names, no ports, no mDNS
        let f = Fixture::new(
            lan_with(&[(GW, 1), (mac(2), 2)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        let sink = RecordingSink::new();
        f.run(ScanKind::Light, &existing, &sink).unwrap();
        assert_eq!(f.names.rdns_calls(), 0);
        assert_eq!(f.names.mdns_calls(), 0);
        assert_eq!(f.ports.calls(), 0);
        assert!(sink.calls().iter().any(|c| matches!(c, Call::Sweep(_))));

        // one new device: it is named and probed, and mDNS runs once
        let f = Fixture::new(
            lan_with(&[(GW, 1), (mac(2), 2), (mac(3), 3)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        f.run(ScanKind::Light, &existing, &RecordingSink::new())
            .unwrap();
        assert_eq!(f.names.rdns_calls(), 1);
        assert_eq!(f.names.mdns_calls(), 1);
        assert_eq!(f.ports.calls(), PORTS.len());
    }

    #[test]
    fn vpn_or_missing_gateway_refuses_before_any_arp() {
        let f = Fixture::new(
            lan_with(&[(GW, 1)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        let sink = RecordingSink::new();
        f.iface.set(IfaceInfo {
            is_vpn: true,
            ..home_iface()
        });
        assert_eq!(
            f.run(ScanKind::Manual, &[], &sink).unwrap_err(),
            ScanError::Vpn
        );
        f.iface.set(IfaceInfo {
            gateway: None,
            ..home_iface()
        });
        assert_eq!(
            f.run(ScanKind::Manual, &[], &sink).unwrap_err(),
            ScanError::NoGateway
        );
        assert_eq!(f.lan.resolve_calls(), 0);
        assert_eq!(f.names.mdns_calls(), 0);
        assert!(sink.calls().is_empty());
    }

    #[test]
    fn a_scan_no_longer_current_at_its_start_sends_nothing() {
        let f = Fixture::new(
            lan_with(&[(GW, 1), (mac(2), 2)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        let sink = RecordingSink::changing_after(0);
        let e = f.run(ScanKind::Manual, &[], &sink).unwrap_err();
        assert_eq!(e, ScanError::NetworkChanged);
        assert!(!sink.wrote());
        assert_eq!(f.lan.resolve_calls(), 0);
        assert_eq!(f.names.mdns_calls(), 0);
        assert_eq!(f.ports.calls(), 0);
    }

    #[test]
    fn network_change_during_the_sweep_writes_nothing() {
        let f = Fixture::new(
            lan_with(&[(GW, 1), (mac(2), 2)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        // current when the sweep starts, not when it is applied
        let sink = RecordingSink::changing_after(1);
        let e = f.run(ScanKind::Manual, &[], &sink).unwrap_err();
        assert_eq!(e, ScanError::NetworkChanged);
        assert!(!sink.wrote());
        assert_eq!(f.names.rdns_calls() + f.names.netbios_calls(), 0);
        assert_eq!(f.ports.calls(), 0);
    }

    #[test]
    fn network_change_after_the_sweep_stops_names_and_ports() {
        let f = Fixture::new(
            lan_with(&[(GW, 1), (mac(2), 2)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        let sink = RecordingSink::changing_on_sweep();
        let e = f.run(ScanKind::Manual, &[], &sink).unwrap_err();
        assert_eq!(e, ScanError::NetworkChanged);
        let calls = sink.calls();
        assert!(calls.iter().any(|c| matches!(c, Call::Sweep(_))));
        assert!(!calls.iter().any(|c| matches!(c, Call::Facts(..))));
        assert_eq!(f.names.rdns_calls(), 0);
        assert_eq!(f.names.netbios_calls(), 0);
        assert_eq!(f.ports.calls(), 0);
    }

    #[test]
    fn network_change_after_a_light_sweep_skips_the_mdns_browse() {
        let existing = [known(GW, 1, None, fresh()), known(mac(2), 2, None, fresh())];
        let f = Fixture::new(
            lan_with(&[(GW, 1), (mac(2), 2), (mac(3), 3)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        let sink = RecordingSink::changing_on_sweep();
        let e = f.run(ScanKind::Light, &existing, &sink).unwrap_err();
        assert_eq!(e, ScanError::NetworkChanged);
        assert_eq!(f.names.mdns_calls(), 0);
        assert_eq!(f.names.rdns_calls(), 0);
        assert_eq!(f.ports.calls(), 0);
        assert!(!sink.calls().iter().any(|c| matches!(c, Call::Facts(..))));
    }

    #[test]
    fn devices_are_applied_before_identification() {
        let lan = lan_with(&[(GW, 1), (mac(2), 2), (mac(3), 3)]);
        let f = Fixture::new(lan, FakeNames::default(), FakePorts::default());
        let sink = RecordingSink::new();
        f.run(ScanKind::Manual, &[], &sink).unwrap();
        let calls = sink.calls();
        let tags: String = calls
            .iter()
            .map(|c| match c {
                Call::Progress(p) if p.phase == ScanPhase::Sweep => 'S',
                Call::Progress(_) => 'I',
                Call::Sweep(_) => 'W',
                Call::Facts(..) => 'F',
            })
            .collect();
        let sweeps = tags.matches('S').count();
        let idents = tags.matches('I').count();
        assert!(sweeps >= 1 && idents >= 1, "{tags}");
        assert_eq!(
            tags,
            format!("{}W{}F", "S".repeat(sweeps), "I".repeat(idents))
        );
        for phase in [ScanPhase::Sweep, ScanPhase::Identify] {
            let done: Vec<u32> = calls
                .iter()
                .filter_map(|c| match c {
                    Call::Progress(p) if p.phase == phase => Some(p.done),
                    _ => None,
                })
                .collect();
            assert!(done.windows(2).all(|w| w[0] < w[1]), "{phase:?} {done:?}");
        }
        let last_sweep = calls
            .iter()
            .rev()
            .find_map(|c| match c {
                Call::Progress(p) if p.phase == ScanPhase::Sweep => Some(*p),
                _ => None,
            })
            .unwrap();
        assert_eq!((last_sweep.done, last_sweep.total), (253, 253));
    }

    #[test]
    fn progress_never_goes_backwards_but_the_final_one_always_gets_through() {
        let sink = RecordingSink::new();
        let m = Monotonic::new(ScanKind::Manual, ScanPhase::Identify, &sink);
        for (d, t) in [(2, 5), (1, 5), (2, 5), (3, 5), (5, 5), (4, 5)] {
            m.send(d, t);
        }
        let done: Vec<u32> = sink
            .calls()
            .iter()
            .filter_map(|c| match c {
                Call::Progress(p) => Some(p.done),
                _ => None,
            })
            .collect();
        assert_eq!(done, vec![2, 3, 5]);
    }

    /// Wraps a fake and records when each ARP resolve or mDNS browse ran.
    struct Timed<T> {
        inner: T,
        spans: Mutex<Vec<(Instant, Instant)>>,
    }

    impl<T> Timed<T> {
        fn new(inner: T) -> Self {
            Self {
                inner,
                spans: Mutex::default(),
            }
        }
        fn time<R>(&self, f: impl FnOnce() -> R) -> R {
            let start = Instant::now();
            let r = f();
            self.spans.lock().unwrap().push((start, Instant::now()));
            r
        }
        fn only_span(&self) -> (Instant, Instant) {
            let spans = self.spans.lock().unwrap();
            assert_eq!(spans.len(), 1, "expected one timed call");
            spans[0]
        }
    }

    impl LanAccess for Timed<FakeLan> {
        fn resolve(&self, target: Ipv4Addr, src: Ipv4Addr) -> ArpResult {
            self.time(|| self.inner.resolve(target, src))
        }
        fn neighbors(
            &self,
        ) -> Result<Vec<crate::discover::NeighborEntry>, crate::probe::WinApiError> {
            self.inner.neighbors()
        }
        fn own_mac(&self) -> Option<[u8; 6]> {
            self.inner.own_mac()
        }
    }

    impl NameSource for Timed<FakeNames> {
        fn reverse_dns(&self, router: Ipv4Addr, ip: Ipv4Addr, timeout: Duration) -> Option<String> {
            self.inner.reverse_dns(router, ip, timeout)
        }
        fn netbios(&self, ip: Ipv4Addr, timeout: Duration) -> Option<String> {
            NameSource::netbios(&self.inner, ip, timeout)
        }
        fn mdns_browse(&self, iface: Ipv4Addr, window: Duration) -> Vec<MdnsHost> {
            self.time(|| self.inner.mdns_browse(iface, window))
        }
    }

    #[test]
    fn mdns_runs_alongside_the_sweep() {
        // One address to sweep; nothing answers, so only the sweep and mDNS run.
        let lan = Arc::new(Timed::new(
            FakeLan::default().delay(Duration::from_millis(100)),
        ));
        let names = Arc::new(Timed::new(
            FakeNames::default().delay(Duration::from_millis(100)),
        ));
        let deps = ScanDeps {
            lan: lan.clone(),
            names: names.clone(),
            ports: Arc::new(FakePorts::default()),
            iface: Arc::new(FakeIface::new(IfaceInfo {
                ipv4: ip(2),
                prefix_len: 30,
                gateway: Some(ip(1)),
                ..home_iface()
            })),
        };
        run_scan(
            &deps,
            &cfg(),
            &req(ScanKind::Manual),
            &[],
            &RecordingSink::new(),
        )
        .unwrap();
        let (arp, browse) = (lan.only_span(), names.only_span());
        // Each started before the other ended: they ran at the same time.
        assert!(arp.0 < browse.1 && browse.0 < arp.1, "{arp:?} {browse:?}");
    }

    #[test]
    fn mdns_browses_only_on_the_scan_interface() {
        let own = home_iface().ipv4;
        let existing = [known(GW, 1, None, fresh())];
        let f = Fixture::new(
            lan_with(&[(GW, 1), (mac(3), 3)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        f.run(ScanKind::Manual, &existing, &RecordingSink::new())
            .unwrap();
        // mac(3) is new to a Light scan, so it browses too
        f.run(ScanKind::Light, &existing, &RecordingSink::new())
            .unwrap();
        let target = known(mac(3), 3, None, None);
        run_identify(&f.deps(), &cfg(), &target, &RecordingSink::new()).unwrap();
        assert_eq!(f.names.mdns_ifaces(), vec![own, own, own]);
    }

    #[test]
    fn identify_one_device_checks_names_and_ports() {
        let names = FakeNames::default().rdns(ip(9), "tv");
        let ports = FakePorts::default().open(ip(9), 8008);
        let f = Fixture::new(lan_with(&[(mac(9), 9)]), names, ports);
        let target = known(mac(9), 9, None, None);
        let sink = RecordingSink::new();
        let got = run_identify(&f.deps(), &cfg(), &target, &sink).unwrap();
        assert_eq!(got.mac, mac(9));
        assert_eq!(got.hostname.as_deref(), Some("tv"));
        assert_eq!(got.open_ports, Some(vec![8008]));
        assert_eq!(f.names.mdns_calls(), 1);
        assert_eq!(f.ports.calls(), PORTS.len());
        // it first checked the device still answers at its address
        assert_eq!(f.lan.resolve_calls(), 1);
        let (facts, rotations, events) = sink.applied_facts();
        assert_eq!(facts, vec![got]);
        assert!(rotations.is_empty() && events.is_empty());
    }

    #[test]
    fn identify_refuses_when_another_device_or_nobody_answers_at_the_address() {
        for lan in [lan_with(&[(mac(10), 9)]), FakeLan::default()] {
            let names = FakeNames::default().rdns(ip(9), "someone-else");
            let f = Fixture::new(lan, names, FakePorts::default().open(ip(9), 8008));
            let target = known(mac(9), 9, Some("phone"), None);
            let sink = RecordingSink::new();
            let e = run_identify(&f.deps(), &cfg(), &target, &sink).unwrap_err();
            assert_eq!(e, ScanError::NotAnswering);
            assert_eq!(
                e.to_string(),
                "That device isn't answering at its last address. Scan the network to find it again."
            );
            assert_eq!(f.lan.resolve_calls(), 1);
            assert_eq!(f.names.mdns_calls(), 0);
            assert_eq!(f.names.rdns_calls() + f.names.netbios_calls(), 0);
            assert_eq!(f.ports.calls(), 0);
            assert!(!sink.wrote());
        }
    }

    #[test]
    fn identify_this_pc_checks_its_own_address_instead_of_arp() {
        let pc = mac(200);
        let own_ip = home_iface().ipv4;
        let f = Fixture::new(
            FakeLan::default().own(pc),
            FakeNames::default(),
            FakePorts::default(),
        );
        let mut target = known(pc, 0, None, None);
        target.ip = own_ip;
        run_identify(&f.deps(), &cfg(), &target, &RecordingSink::new()).unwrap();
        assert_eq!(f.lan.resolve_calls(), 0);

        // this PC has a new address since: the stored one is stale
        target.ip = ip(77);
        let sink = RecordingSink::new();
        let e = run_identify(&f.deps(), &cfg(), &target, &sink).unwrap_err();
        assert_eq!(e, ScanError::NotAnswering);
        assert!(!sink.wrote());
    }

    #[test]
    fn identify_refuses_on_a_vpn_and_after_a_network_change() {
        let f = Fixture::new(
            lan_with(&[(mac(9), 9)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        let target = known(mac(9), 9, None, None);
        f.iface.set(IfaceInfo {
            is_vpn: true,
            ..home_iface()
        });
        let sink = RecordingSink::new();
        let e = run_identify(&f.deps(), &cfg(), &target, &sink).unwrap_err();
        assert_eq!(e, ScanError::Vpn);
        assert_eq!(f.ports.calls(), 0);

        f.iface.set(home_iface());
        let sink = RecordingSink::changing_after(0);
        let e = run_identify(&f.deps(), &cfg(), &target, &sink).unwrap_err();
        assert_eq!(e, ScanError::NetworkChanged);
        assert!(!sink.wrote());
        assert_eq!(f.lan.resolve_calls(), 0);
        assert_eq!(f.names.mdns_calls(), 0);
        assert_eq!(f.ports.calls(), 0);
    }

    #[test]
    fn identify_stops_when_the_network_changes_during_the_mdns_browse() {
        let f = Fixture::new(
            lan_with(&[(mac(9), 9)]),
            FakeNames::default(),
            FakePorts::default(),
        );
        let target = known(mac(9), 9, None, None);
        // current before the ARP check and before the browse, not after it
        let sink = RecordingSink::changing_after(2);
        let e = run_identify(&f.deps(), &cfg(), &target, &sink).unwrap_err();
        assert_eq!(e, ScanError::NetworkChanged);
        assert_eq!(f.names.mdns_calls(), 1);
        assert_eq!(f.names.rdns_calls(), 0);
        assert_eq!(f.names.netbios_calls(), 0);
        assert_eq!(f.ports.calls(), 0);
        assert!(!sink.wrote());
    }

    #[test]
    fn identify_this_pc_at_the_gateway_address_is_not_the_router() {
        let pc = mac(200);
        let f = Fixture::new(
            FakeLan::default().own(pc),
            FakeNames::default(),
            FakePorts::default(),
        );
        // this PC holds the gateway's address
        f.iface.set(IfaceInfo {
            ipv4: ip(1),
            ..home_iface()
        });
        assert_eq!(home_iface().gateway, Some(ip(1)));
        let mut target = known(pc, 1, None, None);
        target.ip = ip(1);
        let got = run_identify(&f.deps(), &cfg(), &target, &RecordingSink::new()).unwrap();
        assert_eq!(got.kind, crate::discover::kind::DeviceKind::ThisPc);
    }

    #[test]
    fn progress_carries_the_scan_kind() {
        let existing = [known(GW, 1, None, fresh())];
        for kind in [ScanKind::Manual, ScanKind::Join, ScanKind::Light] {
            let f = Fixture::new(
                lan_with(&[(GW, 1), (mac(3), 3)]),
                FakeNames::default(),
                FakePorts::default(),
            );
            let sink = RecordingSink::new();
            f.run(kind, &existing, &sink).unwrap();
            let kinds: Vec<ScanKind> = sink
                .calls()
                .iter()
                .filter_map(|c| match c {
                    Call::Progress(p) => Some(p.kind),
                    _ => None,
                })
                .collect();
            assert!(!kinds.is_empty());
            assert!(kinds.iter().all(|k| *k == kind), "{kind:?} {kinds:?}");
        }
    }
}
