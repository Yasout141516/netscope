//! Names, services, open ports and kind for a batch of devices.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::kind::{guess_kind, DeviceKind, KindFacts, NameOrigin};
use super::ports::{probe_each, PortProbe};
use super::{clean_name, MdnsHost, NameSource};

pub struct EnrichTarget {
    pub mac: [u8; 6],
    pub ip: Ipv4Addr,
    pub vendor: Option<String>,
    pub private_mac: bool,
    pub is_gateway: bool,
    pub is_this_pc: bool,
    /// Look up names (reverse DNS and NetBIOS) for this device.
    pub names: bool,
    /// Probe ports for this device.
    pub ports: bool,
    pub prior_hostname: Option<String>,
    pub prior_origin: Option<NameOrigin>,
    pub prior_services: Vec<String>,
    pub prior_ports: Vec<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceFacts {
    pub mac: [u8; 6],
    pub ip: Ipv4Addr,
    pub hostname: Option<String>,
    pub origin: Option<NameOrigin>,
    pub services: Vec<String>,
    /// `None` means ports were not checked this time.
    pub open_ports: Option<Vec<u16>>,
    pub kind: DeviceKind,
}

pub struct EnrichConfig {
    pub name_timeout: Duration,
    pub port_timeout: Duration,
    pub port_concurrency: usize,
    pub name_concurrency: usize,
}

impl Default for EnrichConfig {
    fn default() -> Self {
        Self {
            name_timeout: Duration::from_secs(1),
            port_timeout: Duration::from_millis(500),
            port_concurrency: 32,
            name_concurrency: 32,
        }
    }
}

#[derive(Default, Clone)]
struct Names {
    rdns: Option<String>,
    netbios: Option<String>,
}

/// Counts a target as done once both its name and port work have finished.
struct Progress<'a> {
    remaining: Vec<AtomicUsize>,
    done: AtomicUsize,
    on_done: &'a (dyn Fn(u32, u32) + Sync),
}

impl Progress<'_> {
    fn finish_part(&self, i: usize) {
        if self.remaining[i].fetch_sub(1, Ordering::SeqCst) == 1 {
            let d = self.done.fetch_add(1, Ordering::SeqCst) + 1;
            (self.on_done)(d as u32, self.remaining.len() as u32);
        }
    }
}

fn lookup_names(
    names: &dyn NameSource,
    router: Ipv4Addr,
    ip: Ipv4Addr,
    timeout: Duration,
) -> Names {
    std::thread::scope(|s| {
        let rdns = s.spawn(|| names.reverse_dns(router, ip, timeout));
        let netbios = names.netbios(ip, timeout);
        Names {
            rdns: rdns.join().unwrap_or(None),
            netbios,
        }
    })
}

pub fn enrich(
    names: &dyn NameSource,
    ports: &dyn PortProbe,
    router: Ipv4Addr,
    targets: &[EnrichTarget],
    mdns: &[MdnsHost],
    cfg: &EnrichConfig,
    on_done: &(dyn Fn(u32, u32) + Sync),
) -> Vec<DeviceFacts> {
    let progress = Progress {
        remaining: targets
            .iter()
            .map(|t| AtomicUsize::new(1 + usize::from(t.ports)))
            .collect(),
        done: AtomicUsize::new(0),
        on_done,
    };
    let looked_up: Vec<Mutex<Names>> = targets.iter().map(|_| Mutex::default()).collect();
    let port_ips: Vec<Ipv4Addr> = targets.iter().filter(|t| t.ports).map(|t| t.ip).collect();
    let port_targets: Vec<usize> = (0..targets.len()).filter(|i| targets[*i].ports).collect();
    let found_ports: Mutex<HashMap<Ipv4Addr, Vec<u16>>> = Mutex::default();

    let next = AtomicUsize::new(0);
    let workers = cfg.name_concurrency.max(1).min(targets.len());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(t) = targets.get(i) else { break };
                if t.names {
                    let n = lookup_names(names, router, t.ip, cfg.name_timeout);
                    if let Ok(mut slot) = looked_up[i].lock() {
                        *slot = n;
                    }
                }
                progress.finish_part(i);
            });
        }
        if !port_ips.is_empty() {
            s.spawn(|| {
                probe_each(
                    ports,
                    &port_ips,
                    cfg.port_concurrency,
                    cfg.port_timeout,
                    &|k, open| {
                        if let Ok(mut m) = found_ports.lock() {
                            m.insert(port_ips[k], open);
                        }
                        progress.finish_part(port_targets[k]);
                    },
                );
            });
        }
    });

    let found_ports = found_ports.into_inner().unwrap_or_default();
    let by_ip: HashMap<Ipv4Addr, &MdnsHost> = mdns.iter().map(|h| (h.ip, h)).collect();
    targets
        .iter()
        .zip(looked_up)
        .map(|(t, n)| {
            let n = n.into_inner().unwrap_or_default();
            let m = by_ip.get(&t.ip);
            // Cleaned first, so a name with nothing printable falls through.
            let fresh = [
                (m.and_then(|h| h.hostname.as_deref()), NameOrigin::Mdns),
                (n.netbios.as_deref(), NameOrigin::Netbios),
                (n.rdns.as_deref(), NameOrigin::ReverseDns),
            ]
            .into_iter()
            .find_map(|(name, origin)| name.and_then(clean_name).map(|name| (name, origin)));
            let (hostname, origin) = match fresh {
                Some((name, origin)) => (Some(name), Some(origin)),
                None => (t.prior_hostname.clone(), t.prior_origin),
            };
            let services = match m {
                Some(h) => h.services.clone(),
                None => t.prior_services.clone(),
            };
            let open_ports = t
                .ports
                .then(|| found_ports.get(&t.ip).cloned().unwrap_or_default());
            let kind = guess_kind(&KindFacts {
                is_gateway: t.is_gateway,
                is_this_pc: t.is_this_pc,
                vendor: t.vendor.as_deref(),
                private_mac: t.private_mac,
                hostname: hostname.as_deref(),
                origin,
                services: &services,
                ports: open_ports.as_deref().unwrap_or(&t.prior_ports),
            });
            DeviceFacts {
                mac: t.mac,
                ip: t.ip,
                hostname,
                origin,
                services,
                open_ports,
                kind,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::fake::{FakeNames, FakePorts};
    use std::time::Instant;

    fn ip(n: u8) -> Ipv4Addr {
        Ipv4Addr::new(192, 168, 1, n)
    }

    fn target(n: u8) -> EnrichTarget {
        EnrichTarget {
            mac: [2, 0, 0, 0, 0, n],
            ip: ip(n),
            vendor: None,
            private_mac: false,
            is_gateway: false,
            is_this_pc: false,
            names: true,
            ports: true,
            prior_hostname: None,
            prior_origin: None,
            prior_services: vec![],
            prior_ports: vec![],
        }
    }

    fn run(
        names: &FakeNames,
        ports: &FakePorts,
        t: &[EnrichTarget],
        mdns: &[MdnsHost],
    ) -> Vec<DeviceFacts> {
        enrich(
            names,
            ports,
            ip(1),
            t,
            mdns,
            &EnrichConfig::default(),
            &|_, _| {},
        )
    }

    fn host(n: u8, name: &str) -> MdnsHost {
        MdnsHost {
            ip: ip(n),
            hostname: Some(name.to_string()),
            services: vec!["_airplay._tcp".to_string()],
        }
    }

    #[test]
    fn hostname_prefers_mdns_then_netbios_then_reverse_dns() {
        let names = FakeNames::default()
            .rdns(ip(2), "rdns-2")
            .netbios(ip(2), "nb-2")
            .rdns(ip(3), "rdns-3")
            .netbios(ip(3), "nb-3")
            .rdns(ip(4), "rdns-4");
        let ports = FakePorts::default();
        let t = [target(2), target(3), target(4)];
        let got = run(&names, &ports, &t, &[host(2, "mdns-2")]);
        assert_eq!(got[0].hostname.as_deref(), Some("mdns-2"));
        assert_eq!(got[0].origin, Some(NameOrigin::Mdns));
        assert_eq!(got[0].services, vec!["_airplay._tcp".to_string()]);
        assert_eq!(got[1].hostname.as_deref(), Some("nb-3"));
        assert_eq!(got[1].origin, Some(NameOrigin::Netbios));
        assert_eq!(got[2].hostname.as_deref(), Some("rdns-4"));
        assert_eq!(got[2].origin, Some(NameOrigin::ReverseDns));
    }

    #[test]
    fn names_from_every_source_are_cleaned_and_an_empty_one_falls_through() {
        let names = FakeNames::default()
            .netbios(ip(2), "DESKTOP-7Q2\u{7}\0")
            .rdns(ip(3), "evil\u{202E}vt")
            .netbios(ip(4), "nb\u{200B}-4");
        let t = [target(2), target(3), target(4)];
        // mDNS for 2 has nothing printable left, so NetBIOS is used instead
        let got = run(
            &names,
            &FakePorts::default(),
            &t,
            &[host(2, "\u{202E}\u{FEFF}"), host(4, "tv\u{2066}-4\n")],
        );
        assert_eq!(got[0].hostname.as_deref(), Some("DESKTOP-7Q2"));
        assert_eq!(got[0].origin, Some(NameOrigin::Netbios));
        assert_eq!(got[1].hostname.as_deref(), Some("evilvt"));
        assert_eq!(got[1].origin, Some(NameOrigin::ReverseDns));
        assert_eq!(got[2].hostname.as_deref(), Some("tv-4"));
        assert_eq!(got[2].origin, Some(NameOrigin::Mdns));
    }

    #[test]
    fn prior_facts_survive_when_nothing_new_is_found() {
        let mut t = target(2);
        t.prior_hostname = Some("old-name".into());
        t.prior_origin = Some(NameOrigin::Netbios);
        t.prior_services = vec!["_ipp._tcp".into()];
        t.prior_ports = vec![9100];
        t.ports = false;
        let got = run(&FakeNames::default(), &FakePorts::default(), &[t], &[]);
        assert_eq!(got[0].hostname.as_deref(), Some("old-name"));
        assert_eq!(got[0].origin, Some(NameOrigin::Netbios));
        assert_eq!(got[0].services, vec!["_ipp._tcp".to_string()]);
        assert_eq!(got[0].open_ports, None);
        assert_eq!(got[0].kind, DeviceKind::Printer);
    }

    #[test]
    fn enrich_skips_ports_when_not_asked() {
        let mut t = target(2);
        t.ports = false;
        let ports = FakePorts::default();
        let got = run(&FakeNames::default(), &ports, &[t], &[]);
        assert_eq!(got[0].open_ports, None);
        assert_eq!(ports.calls(), 0);
    }

    #[test]
    fn names_false_skips_reverse_dns_and_netbios() {
        let mut t = target(2);
        t.names = false;
        let names = FakeNames::default().rdns(ip(2), "x");
        let got = run(&names, &FakePorts::default(), &[t], &[]);
        assert_eq!(names.rdns_calls() + names.netbios_calls(), 0);
        assert_eq!(got[0].hostname, None);
    }

    #[test]
    fn open_ports_feed_the_kind_and_progress_counts_targets() {
        let ports = FakePorts::default().open(ip(2), 9100);
        let done = std::sync::Mutex::new(Vec::new());
        let t = [target(2), target(3)];
        let got = enrich(
            &FakeNames::default(),
            &ports,
            ip(1),
            &t,
            &[],
            &EnrichConfig::default(),
            &|d, total| done.lock().unwrap().push((d, total)),
        );
        assert_eq!(got[0].open_ports, Some(vec![9100]));
        assert_eq!(got[0].kind, DeviceKind::Printer);
        assert_eq!(got[1].open_ports, Some(vec![]));
        let mut d = done.into_inner().unwrap();
        d.sort();
        assert_eq!(d, vec![(1, 2), (2, 2)]);
    }

    #[test]
    fn names_resolve_in_parallel() {
        let names = FakeNames::default().delay(Duration::from_millis(100));
        let t: Vec<EnrichTarget> = (2..22).map(target).collect();
        let start = Instant::now();
        run(&names, &FakePorts::default(), &t, &[]);
        assert!(
            start.elapsed() < Duration::from_millis(400),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn port_progress_does_not_wait_for_the_slowest_device() {
        let ports = FakePorts::default().delay_for(ip(2), Duration::from_millis(300));
        let t = [target(2), target(3), target(4)];
        let stamps = std::sync::Mutex::new(Vec::new());
        enrich(
            &FakeNames::default(),
            &ports,
            ip(1),
            &t,
            &[],
            &EnrichConfig::default(),
            &|d, _| stamps.lock().unwrap().push((d, Instant::now())),
        );
        let s = stamps.into_inner().unwrap();
        assert_eq!(s.len(), 3);
        assert!(
            s[2].1 - s[1].1 >= Duration::from_millis(200),
            "fast devices were held back: {:?}",
            s[2].1 - s[1].1
        );
    }

    #[test]
    fn port_cap_holds_across_all_targets() {
        let ports = FakePorts::default().delay(Duration::from_millis(5));
        let t: Vec<EnrichTarget> = (2..42).map(target).collect();
        run(&FakeNames::default(), &ports, &t, &[]);
        assert!(ports.max_in_flight() <= 32, "{}", ports.max_in_flight());
        assert_eq!(ports.calls(), 40 * 13);
    }
}
