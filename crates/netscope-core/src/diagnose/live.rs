//! The right-now test: a ~5 second, on-demand pass over every layer, judged
//! with the same rules as the stored-history diagnosis. Blocking; the app runs
//! it on `spawn_blocking`.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::evidence::{evidence, EvidenceInput, PcFacts};
use super::{verdict, Mode, Verdict};
use crate::model::{Layer, Sample, SampleKind};
use crate::monitor::tick::{ANCHOR_TCP_PORT, ICMP_TTL, MAX_DNS_SERVERS, TCP_PORTS};
use crate::monitor::{IfaceSource, MonitorConfig, Thresholds};
use crate::net::isp::{trace_route, HopRole, RouteTrace};
use crate::net::link::{throughput_bps, LinkReader, WifiUnavailable};
use crate::probe::dns::DNS_NAMES;
use crate::probe::{ProbeResult, Prober};

const TOTAL_STEPS: u32 = 6;
const WIFI_READS: u32 = 6;
/// Consecutive TCP timeouts after which the router rescue gives up.
const MAX_TCP_MISSES: u32 = 3;
const DNS_QUERIES_PER_SERVER: usize = 6;

#[derive(Clone, Debug)]
pub struct LiveConfig {
    pub anchors: [IpAddr; 2],
    pub thresholds: Thresholds,
    /// Pings per target; also the number of internet rounds.
    pub pings: u32,
    pub interval: Duration,
    pub probe_timeout: Duration,
    /// Gap between the 6 Wi-Fi signal reads.
    pub wifi_interval: Duration,
}

impl Default for LiveConfig {
    fn default() -> Self {
        let m = MonitorConfig::default();
        Self {
            anchors: m.anchors,
            thresholds: m.thresholds,
            pings: 20,
            interval: Duration::from_millis(250),
            probe_timeout: Duration::from_secs(1),
            wifi_interval: Duration::from_millis(500),
        }
    }
}

pub struct LiveDeps {
    pub prober: Arc<dyn Prober>,
    pub link: Arc<dyn LinkReader>,
    pub iface: Arc<dyn IfaceSource>,
    /// The saved route trace for this network, if any.
    pub known_trace: Option<RouteTrace>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub done: u32,
    pub total: u32,
    pub step: Layer,
}

/// One round's outcome: an RTT, or `None` for a lost probe.
type Round = Option<f64>;

fn rtt(r: &ProbeResult) -> Round {
    match r {
        ProbeResult::Reply { rtt_ms, .. } if rtt_ms.is_finite() => Some(*rtt_ms),
        _ => None,
    }
}

/// `n` rounds at a fixed cadence; the cadence does not drift with probe time.
fn paced<T>(n: u32, interval: Duration, mut f: impl FnMut(u32) -> T) -> Vec<T> {
    let start = Instant::now();
    (0..n)
        .map(|i| {
            let out = f(i);
            if i + 1 < n {
                if let Some(wait) = (interval * (i + 1)).checked_sub(start.elapsed()) {
                    thread::sleep(wait);
                }
            }
            out
        })
        .collect()
}

fn ping_burst(cfg: &LiveConfig, prober: &dyn Prober, target: IpAddr) -> Vec<Round> {
    paced(cfg.pings, cfg.interval, |_| {
        rtt(&prober.icmp(target, ICMP_TTL, cfg.probe_timeout))
    })
}

/// First TCP reply among `addrs`, tried at the same time. Returns as soon as
/// one port answers; a filtered sibling port finishes (and is dropped) in its
/// own detached thread instead of holding the round for the full timeout.
fn tcp_any(
    cfg: &LiveConfig,
    prober: &Arc<dyn Prober>,
    addrs: &[SocketAddr],
) -> Option<(SocketAddr, f64)> {
    let (tx, rx) = mpsc::channel();
    for addr in addrs {
        let (tx, prober) = (tx.clone(), Arc::clone(prober));
        let (addr, timeout) = (*addr, cfg.probe_timeout);
        thread::spawn(move || {
            if let Some(r) = rtt(&prober.tcp_connect(addr, timeout)) {
                let _ = tx.send((addr, r));
            }
        });
    }
    drop(tx);
    // Ends on the first reply, or once every sender is gone with none.
    rx.recv().ok()
}

fn sample(kind: SampleKind, r: Round) -> Sample {
    Sample {
        network_id: String::new(),
        kind,
        ts_ms: 0,
        value: r,
        ok: r.is_some(),
    }
}

fn samples(kind: SampleKind, rounds: &[Round]) -> Vec<Sample> {
    rounds.iter().map(|r| sample(kind, *r)).collect()
}

/// Same rule as the monitor's C2 fix: a router that ignores ICMP while the
/// internet answers through it is fine if it answers TCP 80/443.
fn router_rounds(
    cfg: &LiveConfig,
    prober: &Arc<dyn Prober>,
    gateway: IpAddr,
    mut icmp: Vec<Round>,
    anchors_answered: bool,
) -> Vec<Round> {
    if icmp.iter().any(Option::is_some) || !anchors_answered {
        return icmp;
    }
    let addrs: Vec<SocketAddr> = TCP_PORTS
        .iter()
        .map(|p| SocketAddr::new(gateway, *p))
        .collect();
    // One dead round means TCP is silent too: do not wait out every round.
    let Some((port, first)) = tcp_any(cfg, prober, &addrs) else {
        return icmp;
    };
    // The remaining rounds ask only the port that answered, so a filtered
    // sibling port cannot add its timeout to every round.
    // Three misses in a row already make the layer Bad, so stop there and
    // leave the rest lost rather than wait out every remaining timeout.
    icmp.fill(None);
    icmp[0] = Some(first);
    let mut misses = 0;
    for r in icmp.iter_mut().skip(1) {
        *r = rtt(&prober.tcp_connect(port, cfg.probe_timeout));
        misses = if r.is_some() { 0 } else { misses + 1 };
        if misses >= MAX_TCP_MISSES {
            break;
        }
    }
    icmp
}

/// Per round, the better of the two anchors.
fn best_of(a: &[Round], b: &[Round]) -> Vec<Round> {
    a.iter()
        .zip(b)
        .map(|(x, y)| match (x, y) {
            (Some(x), Some(y)) => Some(x.min(*y)),
            (x, y) => x.or(*y),
        })
        .collect()
}

fn dns_rounds(cfg: &LiveConfig, prober: &dyn Prober, servers: &[IpAddr]) -> Vec<Round> {
    thread::scope(|s| {
        let handles: Vec<_> = servers
            .iter()
            .take(MAX_DNS_SERVERS)
            .enumerate()
            .map(|(k, server)| {
                s.spawn(move || {
                    (0..DNS_QUERIES_PER_SERVER)
                        .map(|i| {
                            let name =
                                DNS_NAMES[(k * DNS_QUERIES_PER_SERVER + i) % DNS_NAMES.len()];
                            rtt(&prober.dns(*server, name, cfg.probe_timeout))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    })
}

fn join<T>(h: thread::ScopedJoinHandle<'_, T>) -> T {
    h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}

fn provider_addr(trace: &RouteTrace) -> Option<IpAddr> {
    trace
        .hops
        .iter()
        .find(|h| h.role == HopRole::Provider)
        .and_then(|h| h.addr.as_deref())
        .and_then(|a| a.parse().ok())
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Runs the test. Returns the verdict and, when the ISP hop had to be traced
/// here, the new trace for the caller to store (`None` when one was already
/// known). Calls `on_progress` after the PC, the Wi-Fi and each layer.
pub fn run_now(
    cfg: &LiveConfig,
    deps: &LiveDeps,
    peak_throughput_7d: Option<f64>,
    on_progress: &(dyn Fn(Progress) + Sync),
) -> (Verdict, Option<RouteTrace>) {
    // The count is bumped and reported under one lock, so the callback never
    // sees `done` go backwards.
    let done = Mutex::new(0u32);
    let step = |layer: Layer| {
        let mut n = done.lock().unwrap_or_else(|e| e.into_inner());
        *n += 1;
        on_progress(Progress {
            done: *n,
            total: TOTAL_STEPS,
            step: layer,
        });
    };
    // A missing or non-positive peak says nothing about "heavy" traffic.
    let peak_throughput_7d = peak_throughput_7d.filter(|p| p.is_finite() && *p > 0.0);
    let prober: &dyn Prober = deps.prober.as_ref();
    let link: &dyn LinkReader = deps.link.as_ref();
    let thresholds = cfg.thresholds;

    let iface = match deps.iface.current() {
        Ok(i) => i,
        Err(_) => {
            // Nothing else can be measured without an interface. The Wi-Fi
            // row is not read here: only whether a Wi-Fi adapter exists.
            let wifi_adapter_present = link.wifi() != Err(WifiUnavailable::NoAdapter);
            step(Layer::Pc);
            step(Layer::Wifi);
            let ev = evidence(&EvidenceInput {
                samples: &[],
                rollups: &[],
                thresholds,
                is_wifi: wifi_adapter_present,
                isp_hop_known: false,
                vpn: false,
                peak_throughput_7d,
                pc: PcFacts {
                    connected: false,
                    wifi_adapter_present,
                    ..PcFacts::default()
                },
            });
            return (verdict(&ev, Mode::Now), None);
        }
    };
    step(Layer::Pc);

    let gateway = iface.gateway.map(IpAddr::V4);
    let known_hop = deps.known_trace.as_ref().and_then(provider_addr);
    let need_trace = known_hop.is_none() && deps.known_trace.is_none();
    let anchors_pending = AtomicUsize::new(2);
    let start_bytes = (Instant::now(), link.bytes_total());

    struct Out {
        wifi: Vec<Round>,
        router: Vec<Round>,
        dns: Vec<Round>,
        isp: Vec<Round>,
        internet: Vec<Round>,
        trace: Option<RouteTrace>,
        isp_hop_known: bool,
    }

    let out = thread::scope(|s| {
        let wifi = s.spawn(|| {
            let rounds = if iface.is_wifi {
                paced(WIFI_READS, cfg.wifi_interval, |_| {
                    link.wifi().ok().map(|w| f64::from(w.rssi_dbm))
                })
            } else {
                Vec::new()
            };
            step(Layer::Wifi);
            rounds
        });
        let anchor = |ip: IpAddr| {
            let anchors_pending = &anchors_pending;
            let step = &step;
            s.spawn(move || {
                let r = ping_burst(cfg, prober, ip);
                if anchors_pending.fetch_sub(1, Ordering::SeqCst) == 1 {
                    step(Layer::Internet);
                }
                r
            })
        };
        let a0 = anchor(cfg.anchors[0]);
        let a1 = anchor(cfg.anchors[1]);
        let router_icmp = s.spawn(|| gateway.map(|g| ping_burst(cfg, prober, g)));
        let dns = s.spawn(|| {
            let r = dns_rounds(cfg, prober, &iface.dns_servers);
            step(Layer::Dns);
            r
        });
        let isp = s.spawn(|| {
            let (hop, trace) = if need_trace {
                let (disc, hops) = trace_route(prober, &iface, cfg.anchors[0], 1);
                let trace = RouteTrace {
                    ts_ms: now_ms(),
                    hops,
                };
                (
                    provider_addr(&trace).or(match disc.hop {
                        crate::net::isp::IspHop::Hop(h) => Some(h),
                        _ => None,
                    }),
                    Some(trace),
                )
            } else {
                (known_hop, None)
            };
            let rounds = hop.map(|h| ping_burst(cfg, prober, h)).unwrap_or_default();
            step(Layer::Isp);
            (rounds, hop.is_some(), trace)
        });

        let a0 = join(a0);
        let a1 = join(a1);
        let internet = internet_fallback(cfg, &deps.prober, best_of(&a0, &a1));
        let router = match (gateway, join(router_icmp)) {
            (Some(g), Some(icmp)) => {
                let answered = internet.iter().any(Option::is_some);
                router_rounds(cfg, &deps.prober, g, icmp, answered)
            }
            _ => Vec::new(),
        };
        step(Layer::Router);
        let (isp, isp_hop_known, trace) = join(isp);
        Out {
            wifi: join(wifi),
            router,
            dns: join(dns),
            isp,
            internet,
            trace,
            isp_hop_known,
        }
    });

    let end_bytes = (Instant::now(), link.bytes_total());
    let throughput = match (start_bytes.1, end_bytes.1) {
        (Some(a), Some(b)) => {
            let dt = end_bytes.0.duration_since(start_bytes.0).as_millis() as i64;
            throughput_bps((0, a), (dt, b))
        }
        _ => None,
    };

    let mut all = Vec::new();
    all.extend(samples(SampleKind::WifiRssi, &out.wifi));
    all.extend(samples(SampleKind::Router, &out.router));
    all.extend(samples(SampleKind::Dns, &out.dns));
    all.extend(samples(SampleKind::Isp, &out.isp));
    all.extend(samples(SampleKind::Internet, &out.internet));
    all.extend(throughput.map(|v| sample(SampleKind::Throughput, Some(v))));

    let ev = evidence(&EvidenceInput {
        samples: &all,
        rollups: &[],
        thresholds,
        is_wifi: iface.is_wifi,
        isp_hop_known: out.isp_hop_known,
        vpn: iface.is_vpn,
        peak_throughput_7d,
        pc: PcFacts {
            connected: true,
            adapter: Some(iface.adapter.clone()),
            ipv4: Some(iface.ipv4.to_string()),
            gateway: iface.gateway.map(|g| g.to_string()),
            wifi_adapter_present: iface.is_wifi,
        },
    });
    (verdict(&ev, Mode::Now), out.trace)
}

/// Anchors that ignore ICMP but answer TCP 443 are still the internet.
fn internet_fallback(
    cfg: &LiveConfig,
    prober: &Arc<dyn Prober>,
    mut rounds: Vec<Round>,
) -> Vec<Round> {
    if rounds.iter().any(Option::is_some) {
        return rounds;
    }
    let addrs: Vec<SocketAddr> = cfg
        .anchors
        .iter()
        .map(|ip| SocketAddr::new(*ip, ANCHOR_TCP_PORT))
        .collect();
    if let Some((_, r)) = tcp_any(cfg, prober, &addrs) {
        rounds.fill(Some(r));
    }
    rounds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnose::{Confidence, Culprit, Judgement};
    use crate::net::iface::{IfaceError, IfaceInfo};
    use crate::net::isp::TraceHop;
    use crate::net::link::{FakeLinkReader, WifiLink, WifiUnavailable};
    use crate::probe::fake::{FakeProber, ProbeKey};
    use crate::probe::ProbeResult;
    use std::net::IpAddr;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;
    use std::time::Instant;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn reply(rtt_ms: f64, from: &str) -> ProbeResult {
        ProbeResult::Reply {
            rtt_ms,
            from: ip(from),
        }
    }

    struct FixedIface(Result<IfaceInfo, IfaceError>);

    impl IfaceSource for FixedIface {
        fn current(&self) -> Result<IfaceInfo, IfaceError> {
            self.0.clone()
        }
    }

    fn home(is_wifi: bool) -> IfaceInfo {
        IfaceInfo {
            is_wifi,
            dns_servers: vec![ip("192.168.0.1")],
            ..IfaceInfo::test_default()
        }
    }

    fn wifi_link() -> Arc<FakeLinkReader> {
        let l = FakeLinkReader::new();
        *l.wifi.lock().unwrap() = Ok(WifiLink {
            ssid: None,
            rssi_dbm: -60,
            link_mbps: None,
        });
        *l.bytes.lock().unwrap() = Some(1000);
        Arc::new(l)
    }

    fn healthy() -> FakeProber {
        FakeProber::new()
            .script(
                ProbeKey::Icmp(ip("192.168.0.1"), 64),
                vec![reply(2.0, "192.168.0.1")],
            )
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 64),
                vec![reply(10.0, "1.1.1.1")],
            )
            .script(
                ProbeKey::Icmp(ip("8.8.8.8"), 64),
                vec![reply(12.0, "8.8.8.8")],
            )
            .script(
                ProbeKey::Icmp(ip("203.0.113.9"), 64),
                vec![reply(5.0, "203.0.113.9")],
            )
            .script(
                ProbeKey::Dns(ip("192.168.0.1")),
                vec![reply(20.0, "192.168.0.1")],
            )
    }

    fn trace_with_provider() -> RouteTrace {
        RouteTrace {
            ts_ms: 0,
            hops: vec![
                TraceHop {
                    ttl: 1,
                    addr: Some("192.168.0.1".into()),
                    rtt_ms: Some(2.0),
                    loss_pct: None,
                    role: HopRole::Router,
                },
                TraceHop {
                    ttl: 2,
                    addr: Some("203.0.113.9".into()),
                    rtt_ms: Some(5.0),
                    loss_pct: None,
                    role: HopRole::Provider,
                },
            ],
        }
    }

    fn cfg() -> LiveConfig {
        LiveConfig {
            pings: 6,
            interval: Duration::from_millis(1),
            wifi_interval: Duration::from_millis(1),
            ..LiveConfig::default()
        }
    }

    fn deps(
        prober: FakeProber,
        iface: Result<IfaceInfo, IfaceError>,
        link: Arc<FakeLinkReader>,
        known: Option<RouteTrace>,
    ) -> LiveDeps {
        LiveDeps {
            prober: Arc::new(prober),
            link,
            iface: Arc::new(FixedIface(iface)),
            known_trace: known,
        }
    }

    fn run(cfg: &LiveConfig, d: &LiveDeps) -> (Verdict, Option<RouteTrace>, u32) {
        let done = AtomicU32::new(0);
        let (v, t) = run_now(cfg, d, None, &|p: Progress| {
            assert_eq!(p.total, 6);
            done.fetch_max(p.done, Ordering::SeqCst);
        });
        (v, t, done.load(Ordering::SeqCst))
    }

    fn j(v: &Verdict, l: Layer) -> Judgement {
        v.layers.iter().find(|r| r.layer == l).unwrap().judgement
    }

    #[test]
    fn healthy_network_passes_every_layer() {
        let d = deps(
            healthy(),
            Ok(home(true)),
            wifi_link(),
            Some(trace_with_provider()),
        );
        let (v, _, done) = run(&cfg(), &d);
        assert_eq!(v.culprit, Culprit::None, "{v:?}");
        assert_eq!(v.confidence, Confidence::High);
        for r in &v.layers {
            assert_eq!(r.judgement, Judgement::Good, "{:?}", r.layer);
        }
        assert_eq!(done, 6);
    }

    #[test]
    fn dead_router_is_the_culprit() {
        let p = healthy()
            .script(
                ProbeKey::Icmp(ip("192.168.0.1"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Icmp(ip("8.8.8.8"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Icmp(ip("203.0.113.9"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(ProbeKey::Dns(ip("192.168.0.1")), vec![ProbeResult::Timeout]);
        let d = deps(p, Ok(home(true)), wifi_link(), Some(trace_with_provider()));
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(v.culprit, Culprit::Router, "{v:?}");
        assert_eq!(v.confidence, Confidence::High);
    }

    #[test]
    fn router_ignoring_icmp_uses_tcp_and_passes() {
        let p = healthy()
            .script(
                ProbeKey::Icmp(ip("192.168.0.1"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Tcp("192.168.0.1:80".parse().unwrap()),
                vec![reply(3.0, "192.168.0.1")],
            );
        let d = deps(p, Ok(home(true)), wifi_link(), Some(trace_with_provider()));
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(j(&v, Layer::Router), Judgement::Good, "{v:?}");
        assert_eq!(v.culprit, Culprit::None);
    }

    #[test]
    fn dns_server_silent_blames_dns() {
        let p = healthy().script(ProbeKey::Dns(ip("192.168.0.1")), vec![ProbeResult::Timeout]);
        let d = deps(p, Ok(home(true)), wifi_link(), Some(trace_with_provider()));
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(v.culprit, Culprit::Dns, "{v:?}");
    }

    #[test]
    fn anchors_down_with_lossy_hop_blames_the_provider() {
        let p = healthy()
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Icmp(ip("8.8.8.8"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Icmp(ip("203.0.113.9"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(ProbeKey::Dns(ip("192.168.0.1")), vec![ProbeResult::Timeout]);
        let d = deps(p, Ok(home(true)), wifi_link(), Some(trace_with_provider()));
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(v.culprit, Culprit::Provider, "{v:?}");
    }

    #[test]
    fn wifi_turned_off_blames_wifi() {
        for err in [WifiUnavailable::NotConnected, WifiUnavailable::LocationOff] {
            let link = FakeLinkReader::new();
            *link.wifi.lock().unwrap() = Err(err);
            let d = deps(
                healthy(),
                Err(IfaceError::NoDefaultInterface),
                Arc::new(link),
                None,
            );
            let (v, t, _) = run(&cfg(), &d);
            assert_eq!(v.culprit, Culprit::Wifi, "{err:?}: {v:?}");
            assert!(t.is_none());
        }
    }

    #[test]
    fn no_adapter_blames_the_pc() {
        let d = deps(
            healthy(),
            Err(IfaceError::NoDefaultInterface),
            Arc::new(FakeLinkReader::new()),
            None,
        );
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(v.culprit, Culprit::Pc);
        assert_eq!(v.headline, "This PC isn't connected.");
    }

    #[test]
    fn unknown_hop_is_traced_once() {
        let p = healthy()
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 1),
                vec![ProbeResult::TtlExpired {
                    rtt_ms: 2.0,
                    from: ip("192.168.0.1"),
                }],
            )
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 2),
                vec![ProbeResult::TtlExpired {
                    rtt_ms: 5.0,
                    from: ip("203.0.113.9"),
                }],
            )
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 3),
                vec![reply(10.0, "1.1.1.1")],
            );
        let d = deps(p, Ok(home(true)), wifi_link(), None);
        let (v, t, _) = run(&cfg(), &d);
        let t = t.expect("trace returned");
        assert!(t.hops.iter().any(|h| h.role == HopRole::Provider));
        assert_eq!(j(&v, Layer::Isp), Judgement::Good, "{v:?}");
    }

    #[test]
    fn burst_runs_layers_concurrently() {
        // Four bursts of 20 pings at 25 ms: ~0.5 s concurrent, ~2 s if run one
        // after another. The 1.2 s bound leaves 2.4x headroom for a loaded
        // machine and still fails a sequential implementation.
        let cfg = LiveConfig {
            pings: 20,
            interval: Duration::from_millis(25),
            wifi_interval: Duration::from_millis(1),
            ..LiveConfig::default()
        };
        let d = deps(
            healthy(),
            Ok(home(false)),
            wifi_link(),
            Some(trace_with_provider()),
        );
        let start = Instant::now();
        let (v, _, _) = run(&cfg, &d);
        let took = start.elapsed();
        assert!(took < Duration::from_millis(1200), "took {took:?}");
        assert_eq!(v.culprit, Culprit::None, "{v:?}");
    }

    #[test]
    fn icmp_blocked_everywhere_but_tcp_works_is_not_the_routers_fault() {
        let p = healthy()
            .script(
                ProbeKey::Icmp(ip("192.168.0.1"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Icmp(ip("8.8.8.8"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Icmp(ip("203.0.113.9"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Tcp("192.168.0.1:80".parse().unwrap()),
                vec![reply(3.0, "192.168.0.1")],
            )
            .script(
                ProbeKey::Tcp("1.1.1.1:443".parse().unwrap()),
                vec![reply(15.0, "1.1.1.1")],
            );
        let d = deps(p, Ok(home(true)), wifi_link(), Some(trace_with_provider()));
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(j(&v, Layer::Router), Judgement::Good, "{v:?}");
        assert_eq!(j(&v, Layer::Internet), Judgement::Good, "{v:?}");
        assert_ne!(v.culprit, Culprit::Router, "{v:?}");
    }

    #[test]
    fn progress_done_counts_up_in_order() {
        let d = deps(
            healthy(),
            Ok(home(true)),
            wifi_link(),
            Some(trace_with_provider()),
        );
        let seen = Mutex::new(Vec::new());
        run_now(&cfg(), &d, None, &|p: Progress| {
            seen.lock().unwrap().push(p.done)
        });
        assert_eq!(*seen.lock().unwrap(), vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn a_missing_or_zero_peak_is_not_heavy_traffic() {
        for peak in [None, Some(0.0), Some(-5.0)] {
            // Router down, everything else fine: heavy traffic would soften
            // the verdict to Low confidence.
            let p = healthy().script(
                ProbeKey::Icmp(ip("192.168.0.1"), 64),
                vec![ProbeResult::Timeout],
            );
            let link = wifi_link();
            let d = deps(p, Ok(home(true)), link.clone(), Some(trace_with_provider()));
            // Counter moves between the two reads.
            let bump = std::thread::spawn({
                let link = link.clone();
                move || {
                    for i in 0..200u64 {
                        *link.bytes.lock().unwrap() = Some(1000 + i * 1_000_000);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            });
            let (v, _) = run_now(&cfg(), &d, peak, &|_| {});
            bump.join().unwrap();
            assert_eq!(v.culprit, Culprit::Router, "{peak:?}: {v:?}");
            assert_eq!(v.confidence, Confidence::High, "{peak:?}: {v:?}");
        }
    }

    /// Delays TCP connects to chosen ports, like a filtered port that only
    /// fails after the probe timeout.
    struct SlowPort {
        inner: FakeProber,
        slow: u16,
        delay: Duration,
    }

    impl Prober for SlowPort {
        fn icmp(&self, t: IpAddr, ttl: u8, to: Duration) -> ProbeResult {
            self.inner.icmp(t, ttl, to)
        }
        fn tcp_connect(&self, a: std::net::SocketAddr, to: Duration) -> ProbeResult {
            if a.port() == self.slow {
                std::thread::sleep(self.delay);
                return ProbeResult::Timeout;
            }
            self.inner.tcp_connect(a, to)
        }
        fn dns(&self, s: IpAddr, n: &str, to: Duration) -> ProbeResult {
            self.inner.dns(s, n, to)
        }
    }

    #[test]
    fn tcp_rescue_does_not_wait_for_a_filtered_sibling_port() {
        // Router web UI on 80, 443 filtered (fails after 100 ms). Waiting for
        // both ports every round would cost 20 x 100 ms = 2 s; probing only
        // the answering port costs a few ms. The 1 s bound is generous.
        let inner = healthy()
            .script(
                ProbeKey::Icmp(ip("192.168.0.1"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Tcp("192.168.0.1:80".parse().unwrap()),
                vec![reply(3.0, "192.168.0.1")],
            );
        let prober = Arc::new(SlowPort {
            inner,
            slow: 443,
            delay: Duration::from_millis(100),
        });
        let cfg = LiveConfig {
            pings: 20,
            interval: Duration::from_millis(1),
            probe_timeout: Duration::from_millis(100),
            wifi_interval: Duration::from_millis(1),
            ..LiveConfig::default()
        };
        let d = LiveDeps {
            prober,
            link: wifi_link(),
            iface: Arc::new(FixedIface(Ok(home(true)))),
            known_trace: Some(trace_with_provider()),
        };
        let start = Instant::now();
        let (v, _, _) = run(&cfg, &d);
        let took = start.elapsed();
        assert_eq!(j(&v, Layer::Router), Judgement::Good, "{v:?}");
        assert!(took < Duration::from_millis(1000), "took {took:?}");
    }

    /// Router TCP answers once, then every connect takes `delay` and fails.
    struct AnswersOnce {
        inner: FakeProber,
        tcp_calls: AtomicU32,
        delay: Duration,
    }

    impl Prober for AnswersOnce {
        fn icmp(&self, t: IpAddr, ttl: u8, to: Duration) -> ProbeResult {
            self.inner.icmp(t, ttl, to)
        }
        fn tcp_connect(&self, a: std::net::SocketAddr, to: Duration) -> ProbeResult {
            if a.ip() == ip("192.168.0.1") && a.port() == 80 {
                if self.tcp_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    return reply(3.0, "192.168.0.1");
                }
                std::thread::sleep(self.delay);
                return ProbeResult::Timeout;
            }
            self.inner.tcp_connect(a, to)
        }
        fn dns(&self, s: IpAddr, n: &str, to: Duration) -> ProbeResult {
            self.inner.dns(s, n, to)
        }
    }

    #[test]
    fn tcp_rescue_gives_up_after_three_misses_on_a_failing_router() {
        // 20 rounds at 100 ms each would take 2 s; the rescue stops after 3
        // misses (~0.3 s). The 1.2 s bound leaves headroom for a loaded machine.
        let inner = healthy().script(
            ProbeKey::Icmp(ip("192.168.0.1"), 64),
            vec![ProbeResult::Timeout],
        );
        let prober = Arc::new(AnswersOnce {
            inner,
            tcp_calls: AtomicU32::new(0),
            delay: Duration::from_millis(100),
        });
        let cfg = LiveConfig {
            pings: 20,
            interval: Duration::from_millis(1),
            probe_timeout: Duration::from_millis(100),
            wifi_interval: Duration::from_millis(1),
            ..LiveConfig::default()
        };
        let d = LiveDeps {
            prober: prober.clone(),
            link: wifi_link(),
            iface: Arc::new(FixedIface(Ok(home(true)))),
            known_trace: Some(trace_with_provider()),
        };
        let start = Instant::now();
        let (v, _, _) = run(&cfg, &d);
        let took = start.elapsed();
        assert_eq!(j(&v, Layer::Router), Judgement::Bad, "{v:?}");
        assert!(took < Duration::from_millis(1200), "took {took:?}");
        // 1 answered round + 3 misses; the 443 sibling is never retried.
        assert_eq!(prober.tcp_calls.load(Ordering::SeqCst), 4);
    }
}
