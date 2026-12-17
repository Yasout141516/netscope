//! mDNS browse: which hosts announce which services (best effort).

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent};

use super::MdnsHost;

pub const SERVICE_TYPES: [&str; 13] = [
    "_airplay._tcp.local.",
    "_raop._tcp.local.",
    "_googlecast._tcp.local.",
    "_spotify-connect._tcp.local.",
    "_ipp._tcp.local.",
    "_printer._tcp.local.",
    "_pdl-datastream._tcp.local.",
    "_smb._tcp.local.",
    "_workstation._tcp.local.",
    "_device-info._tcp.local.",
    "_companion-link._tcp.local.",
    "_hap._tcp.local.",
    "_http._tcp.local.",
];

/// How long to wait for the daemon to confirm its shutdown.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(20);

/// `"Living-Room-TV.local."` becomes `"Living-Room-TV"`; nothing usable is `None`.
pub fn mdns_hostname(h: &str) -> Option<String> {
    let label = h.split('.').next()?.trim();
    (!label.is_empty()).then(|| label.to_string())
}

pub(crate) struct Resolved {
    pub ip: Ipv4Addr,
    pub hostname: String,
    pub service_type: String,
}

/// One host per IPv4 address, services short, sorted and deduped.
pub(crate) fn fold_hosts(found: Vec<Resolved>) -> Vec<MdnsHost> {
    let mut by_ip: BTreeMap<Ipv4Addr, (Option<String>, BTreeSet<String>)> = BTreeMap::new();
    for r in found {
        let (hostname, services) = by_ip.entry(r.ip).or_default();
        if hostname.is_none() {
            *hostname = mdns_hostname(&r.hostname);
        }
        let short = r.service_type.trim_end_matches('.');
        let short = short.strip_suffix(".local").unwrap_or(short);
        if !short.is_empty() {
            services.insert(short.to_string());
        }
    }
    by_ip
        .into_iter()
        .map(|(ip, (hostname, services))| MdnsHost {
            ip,
            hostname,
            services: services.into_iter().collect(),
        })
        .collect()
}

/// Browse every service type for `window`, on the interface that owns `iface`
/// only (never a VPN, a second NIC or a virtual switch). A daemon that cannot
/// start, be limited to that interface, or browse gives an empty list; mDNS is
/// a bonus source.
pub fn browse(iface: Ipv4Addr, window: Duration) -> Vec<MdnsHost> {
    let daemon = match ServiceDaemon::new() {
        Ok(d) => d,
        Err(_) => {
            tracing::warn!("mDNS daemon did not start");
            return Vec::new();
        }
    };
    // The daemon applies commands in order, so this takes effect before the
    // first query goes out.
    let limited = daemon
        .disable_interface(IfKind::All)
        .and_then(|()| daemon.enable_interface(IfKind::Addr(IpAddr::V4(iface))));
    if limited.is_err() {
        tracing::warn!("mDNS browse could not be limited to the scan's interface");
        let _ = daemon.shutdown();
        return Vec::new();
    }
    let receivers: Vec<_> = SERVICE_TYPES
        .iter()
        .filter_map(|t| daemon.browse(t).ok())
        .collect();
    if receivers.is_empty() {
        tracing::warn!("mDNS browse could not start");
        let _ = daemon.shutdown();
        return Vec::new();
    }

    let mut found = Vec::new();
    let deadline = Instant::now() + window;
    loop {
        for rx in &receivers {
            while let Ok(event) = rx.try_recv() {
                if let ServiceEvent::ServiceResolved(svc) = event {
                    for ip in svc.get_addresses_v4() {
                        found.push(Resolved {
                            ip,
                            hostname: svc.get_hostname().to_string(),
                            service_type: svc.ty_domain.clone(),
                        });
                    }
                }
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(POLL));
    }

    // Bounded: an unresponsive daemon must not hold the scan up.
    if let Ok(done) = daemon.shutdown() {
        let _ = done.recv_timeout(SHUTDOWN_WAIT);
    }
    let hosts = fold_hosts(found);
    tracing::debug!(hosts = hosts.len(), "mDNS browse finished");
    hosts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn res(ip: [u8; 4], host: &str, ty: &str) -> Resolved {
        Resolved {
            ip: Ipv4Addr::from(ip),
            hostname: host.into(),
            service_type: ty.into(),
        }
    }

    #[test]
    fn mdns_hostname_drops_the_local_suffix() {
        assert_eq!(
            mdns_hostname("Living-Room-TV.local.").as_deref(),
            Some("Living-Room-TV")
        );
        assert_eq!(mdns_hostname(""), None);
        assert_eq!(mdns_hostname(".local."), None);
    }

    #[test]
    fn mdns_results_group_services_by_ipv4() {
        let hosts = fold_hosts(vec![
            res([192, 168, 0, 9], "tv.local.", "_raop._tcp.local."),
            res([192, 168, 0, 9], "tv.local.", "_airplay._tcp.local."),
            res([192, 168, 0, 9], "tv.local.", "_airplay._tcp.local."),
            res([192, 168, 0, 4], "printer.local.", "_ipp._tcp.local."),
        ]);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].ip, Ipv4Addr::new(192, 168, 0, 4));
        let tv = &hosts[1];
        assert_eq!(tv.hostname.as_deref(), Some("tv"));
        assert_eq!(tv.services, ["_airplay._tcp", "_raop._tcp"]);
    }

    #[test]
    fn every_service_type_ends_in_local() {
        assert!(SERVICE_TYPES.iter().all(|t| t.ends_with("._tcp.local.")));
    }
}
