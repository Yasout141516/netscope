//! TCP port checks for the ports that say what a device is.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

pub const PORTS: [u16; 15] = [
    21, 22, 23, 80, 443, 445, 554, 1900, 3389, 5000, 7000, 8001, 8008, 8080, 9100,
];

/// Most simultaneous connections, whatever the caller asks for.
const MAX_CONCURRENCY: usize = 32;

pub fn port_label(p: u16) -> &'static str {
    match p {
        21 => "FTP",
        22 => "SSH",
        23 => "Telnet",
        80 => "web page",
        443 => "secure web page",
        445 => "Windows file sharing",
        554 => "camera stream (RTSP)",
        1900 => "UPnP",
        3389 => "Remote Desktop",
        5000 => "UPnP or NAS",
        7000 => "AirPlay",
        8001 => "TV remote",
        8008 => "Chromecast",
        8080 => "web page (alt)",
        9100 => "printer",
        _ => "port",
    }
}

/// Blocking TCP reachability check (a fake in tests).
pub trait PortProbe: Send + Sync + 'static {
    fn is_open(&self, addr: SocketAddrV4, timeout: Duration) -> bool;
}

pub struct TcpPortProbe;

impl PortProbe for TcpPortProbe {
    fn is_open(&self, addr: SocketAddrV4, timeout: Duration) -> bool {
        TcpStream::connect_timeout(&SocketAddr::V4(addr), timeout).is_ok()
    }
}

/// Probes every port in `PORTS` on every IP, calling `on_ip(index,
/// open_ports)` (ascending) as soon as each IP's ports have all been tried.
/// The connection cap is shared across all IPs.
pub(crate) fn probe_each(
    p: &dyn PortProbe,
    ips: &[Ipv4Addr],
    concurrency: usize,
    timeout: Duration,
    on_ip: &(dyn Fn(usize, Vec<u16>) + Sync),
) {
    let jobs: Vec<(usize, u16)> = (0..ips.len())
        .flat_map(|i| PORTS.iter().map(move |port| (i, *port)))
        .collect();
    let open: Vec<Mutex<Vec<u16>>> = ips.iter().map(|_| Mutex::default()).collect();
    let left: Vec<AtomicUsize> = ips.iter().map(|_| AtomicUsize::new(PORTS.len())).collect();
    let next = AtomicUsize::new(0);
    let workers = concurrency.clamp(1, MAX_CONCURRENCY).min(jobs.len().max(1));
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                while let Some((i, port)) = jobs.get(next.fetch_add(1, Ordering::SeqCst)) {
                    if p.is_open(SocketAddrV4::new(ips[*i], *port), timeout) {
                        if let Ok(mut v) = open[*i].lock() {
                            v.push(*port);
                        }
                    }
                    if left[*i].fetch_sub(1, Ordering::SeqCst) == 1 {
                        let mut v = open[*i].lock().map(|g| g.clone()).unwrap_or_default();
                        v.sort_unstable();
                        on_ip(*i, v);
                    }
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::fake::FakePorts;
    use std::collections::HashMap;
    use std::net::Ipv4Addr;
    use std::time::Duration;

    /// Each IP's open ports, ascending.
    fn probe_ports(
        p: &dyn PortProbe,
        ips: &[Ipv4Addr],
        concurrency: usize,
        timeout: Duration,
    ) -> HashMap<Ipv4Addr, Vec<u16>> {
        let found = Mutex::new(HashMap::new());
        probe_each(p, ips, concurrency, timeout, &|i, open| {
            found.lock().unwrap().insert(ips[i], open);
        });
        found.into_inner().unwrap()
    }

    #[test]
    fn port_list_is_the_spec_list() {
        assert_eq!(
            PORTS,
            [21, 22, 23, 80, 443, 445, 554, 1900, 3389, 5000, 7000, 8001, 8008, 8080, 9100]
        );
    }

    #[test]
    fn ftp_and_telnet_have_labels() {
        assert_eq!(port_label(21), "FTP");
        assert_eq!(port_label(23), "Telnet");
    }

    #[test]
    fn every_port_has_a_label() {
        for p in PORTS {
            assert_ne!(port_label(p), "port", "port {p}");
        }
        assert_eq!(port_label(1234), "port");
    }

    #[test]
    fn port_probe_caps_concurrency_at_32() {
        let fake = FakePorts::default().delay(Duration::from_millis(20));
        let ips: Vec<Ipv4Addr> = (1..=10).map(|i| Ipv4Addr::new(192, 168, 1, i)).collect();
        probe_ports(&fake, &ips, 64, Duration::from_millis(500));
        assert!(fake.max_in_flight() <= 32, "{}", fake.max_in_flight());
        assert_eq!(fake.calls(), 10 * PORTS.len());
    }

    #[test]
    fn only_open_ports_are_listed_in_order() {
        let ip = Ipv4Addr::new(192, 168, 1, 5);
        let fake = FakePorts::default()
            .open(ip, 9100)
            .open(ip, 22)
            .open(ip, 445);
        let other = Ipv4Addr::new(192, 168, 1, 6);
        let got = probe_ports(&fake, &[ip, other], 8, Duration::from_millis(500));
        assert_eq!(got[&ip], vec![22, 445, 9100]);
        assert!(got[&other].is_empty());
    }
}
