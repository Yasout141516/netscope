//! Scriptable `Prober` for tests (also reused by the app's own tests).

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::{ProbeResult, Prober};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ProbeKey {
    Icmp(IpAddr, u8),
    Tcp(SocketAddr),
    Dns(IpAddr),
}

#[derive(Default)]
pub struct FakeProber {
    scripts: Mutex<HashMap<ProbeKey, VecDeque<ProbeResult>>>,
    calls: AtomicUsize,
    panic_on: Option<usize>,
}

impl FakeProber {
    pub fn new() -> Self {
        Self::default()
    }

    /// Results are consumed in order; the last one repeats forever.
    pub fn script(self, key: ProbeKey, results: Vec<ProbeResult>) -> Self {
        self.scripts
            .lock()
            .unwrap()
            .insert(key, VecDeque::from(results));
        self
    }

    /// Panic on the n-th call (1-based) across icmp, tcp_connect and dns.
    pub fn panic_on_call(mut self, n: usize) -> Self {
        self.panic_on = Some(n);
        self
    }

    fn next(&self, key: ProbeKey) -> ProbeResult {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.panic_on == Some(n) {
            panic!("FakeProber: scripted panic on call {n}");
        }
        let mut scripts = self.scripts.lock().unwrap();
        match scripts.get_mut(&key) {
            Some(q) if q.len() > 1 => q.pop_front().unwrap(),
            Some(q) => q.front().cloned().unwrap_or(ProbeResult::Timeout),
            None => ProbeResult::Timeout,
        }
    }
}

impl Prober for FakeProber {
    fn icmp(&self, target: IpAddr, ttl: u8, _timeout: Duration) -> ProbeResult {
        self.next(ProbeKey::Icmp(target, ttl))
    }

    fn tcp_connect(&self, addr: SocketAddr, _timeout: Duration) -> ProbeResult {
        self.next(ProbeKey::Tcp(addr))
    }

    fn dns(&self, server: IpAddr, _name: &str, _timeout: Duration) -> ProbeResult {
        self.next(ProbeKey::Dns(server))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;
    use std::time::Duration;

    #[test]
    fn scripted_results_play_in_order_then_repeat_last() {
        let ip: IpAddr = "192.168.0.1".parse().unwrap();
        let p = FakeProber::new().script(
            ProbeKey::Icmp(ip, 64),
            vec![
                ProbeResult::Timeout,
                ProbeResult::Reply {
                    rtt_ms: 4.0,
                    from: ip,
                },
            ],
        );
        let t = Duration::from_secs(1);
        assert_eq!(p.icmp(ip, 64, t), ProbeResult::Timeout);
        assert_eq!(
            p.icmp(ip, 64, t),
            ProbeResult::Reply {
                rtt_ms: 4.0,
                from: ip
            }
        );
        assert_eq!(
            p.icmp(ip, 64, t),
            ProbeResult::Reply {
                rtt_ms: 4.0,
                from: ip
            }
        );
    }

    #[test]
    fn unscripted_key_times_out() {
        let p = FakeProber::new();
        assert_eq!(
            p.dns("1.1.1.1".parse().unwrap(), "x.com", Duration::from_secs(1)),
            ProbeResult::Timeout
        );
    }

    #[test]
    fn panic_on_call_panics_on_exactly_the_nth_call() {
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let p = FakeProber::new().panic_on_call(2);
        let t = Duration::from_secs(1);
        assert_eq!(p.icmp(ip, 64, t), ProbeResult::Timeout);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.icmp(ip, 64, t)));
        assert!(r.is_err());
    }

    #[test]
    fn panic_on_call_counts_across_methods() {
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        let p = FakeProber::new().panic_on_call(2);
        let t = Duration::from_secs(1);
        let _ = p.icmp(ip, 64, t);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.dns(ip, "x.com", t)));
        assert!(r.is_err());
    }
}
