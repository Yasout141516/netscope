//! The right-now test: a ~5 second, on-demand pass over every layer. Each
//! round is judged by the monitor's own per-tick rules (`monitor::tick`), so
//! the live verdict and the stored one agree on what is healthy.
//! Blocking; the app runs it on `spawn_blocking`.

use std::net::{IpAddr, SocketAddr};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::evidence::{evidence, EvidenceInput, PcFacts};
use super::{verdict, Mode, Verdict};
use crate::model::{Layer, Obs, Sample, SampleKind};
use crate::monitor::tick::{
    best, sample, to_obs, ANCHOR_TCP_PORT, ICMP_TTL, MAX_DNS_SERVERS, TCP_PORTS,
};
use crate::monitor::{system_clock, IfaceSource, MonitorConfig, Thresholds};
use crate::net::isp::{trace_route, RouteTrace};
use crate::net::link::{throughput_bps, LinkReader, WifiUnavailable};
use crate::probe::dns::DNS_NAMES;
use crate::probe::{ProbeResult, Prober};

const TOTAL_STEPS: u32 = 6;
const WIFI_READS: u32 = 6;
/// Most signal reads tried to get `WIFI_READS` good ones.
const WIFI_MAX_ATTEMPTS: u32 = 10;
/// Consecutive TCP misses after which the router rescue gives up.
const MAX_TCP_MISSES: u32 = 3;
/// DNS rounds; each asks every server at once and keeps the best answer.
/// Twelve, so one or two lost answers stay under the 20% loss line.
const DNS_ROUNDS: usize = 12;
/// DNS rounds asked at the same time. A dead resolver costs one probe
/// timeout per wave, so 12 rounds take 3 waves (about 3 s), not 12 s.
const DNS_WAVE: usize = 4;

#[derive(Clone, Debug)]
pub struct LiveConfig {
    pub anchors: [IpAddr; 2],
    pub thresholds: Thresholds,
    /// Pings per target; also the number of internet rounds.
    pub pings: u32,
    pub interval: Duration,
    pub probe_timeout: Duration,
    /// Gap between Wi-Fi signal reads (6 good ones, at most 10 tries).
    pub wifi_interval: Duration,
}

impl Default for LiveConfig {
    /// The monitor's anchors and thresholds. Live and stored verdicts share
    /// `Thresholds::default()` until Settings (M8) makes thresholds
    /// configurable; then the monitor's real config must be passed here.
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
    /// The saved route trace for this network: the newest one with a provider
    /// hop, else the newest one.
    pub known_trace: Option<RouteTrace>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub done: u32,
    pub total: u32,
    pub step: Layer,
}

/// The RTT of a reply, else `None`.
fn reply_rtt(r: &ProbeResult) -> Option<f64> {
    match r {
        ProbeResult::Reply { rtt_ms, .. } if rtt_ms.is_finite() => Some(*rtt_ms),
        _ => None,
    }
}

/// Sleeps until `offset` after `start`; returns at once if that has passed.
fn sleep_until(start: Instant, offset: Duration) {
    if let Some(wait) = offset.checked_sub(start.elapsed()) {
        thread::sleep(wait);
    }
}

/// `n` rounds at a fixed cadence; the cadence does not drift with probe time.
fn paced<T>(n: u32, interval: Duration, mut f: impl FnMut(u32) -> T) -> Vec<T> {
    let start = Instant::now();
    (0..n)
        .map(|i| {
            let out = f(i);
            if i + 1 < n {
                sleep_until(start, interval * (i + 1));
            }
            out
        })
        .collect()
}

/// Up to `WIFI_READS` good signal readings, one per `wifi_interval`. A failed
/// read is no reading (as in the monitor) and is tried again, up to
/// `WIFI_MAX_ATTEMPTS` reads, so one hiccup does not leave too few to judge.
/// Only a failed RSSI query (`LocationOff`) is retried: no adapter, not joined
/// or the WLAN service stopped is a state, not a failed read.
fn wifi_reads(cfg: &LiveConfig, link: &dyn LinkReader) -> Vec<Obs> {
    let start = Instant::now();
    let mut out = Vec::new();
    for i in 0..WIFI_MAX_ATTEMPTS {
        if i > 0 {
            sleep_until(start, cfg.wifi_interval * i);
        }
        match link.wifi() {
            Ok(w) => out.push(Obs::Rtt(f64::from(w.rssi_dbm))),
            Err(WifiUnavailable::LocationOff) => {}
            Err(_) => break,
        }
        if out.len() >= WIFI_READS as usize {
            break;
        }
    }
    out
}

fn ping_burst(cfg: &LiveConfig, prober: &dyn Prober, target: IpAddr, what: &str) -> Vec<Obs> {
    paced(cfg.pings, cfg.interval, |_| {
        to_obs(&prober.icmp(target, ICMP_TTL, cfg.probe_timeout), what)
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
            if let Some(r) = reply_rtt(&prober.tcp_connect(addr, timeout)) {
                let _ = tx.send((addr, r));
            }
        });
    }
    drop(tx);
    // Ends on the first reply, or once every sender is gone with none.
    rx.recv().ok()
}

fn samples(kind: SampleKind, rounds: &[Obs]) -> Vec<Sample> {
    rounds
        .iter()
        .filter_map(|o| sample("", kind, 0, *o))
        .collect()
}

/// The monitor's per-tick router rule, per round: a silent echo in a round
/// where the internet answered through the router is the router ignoring
/// pings, not loss. Such a round is `Missing` unless TCP 80/443 answers.
/// When the router was silent on every echo, TCP is tried whatever the
/// internet did: a router that ignores pings must not be blamed for an
/// outage past it. If TCP answers, every round is its TCP result (or
/// `Missing`); if not, only the internet-answered rounds are `Missing`.
/// The first round asks both ports; later ones ask only the port that
/// answered, and after three misses in a row the rest stay `Missing` rather
/// than wait out every timeout.
fn router_rounds(
    cfg: &LiveConfig,
    prober: &Arc<dyn Prober>,
    gateway: IpAddr,
    mut rounds: Vec<Obs>,
    internet: &[Obs],
) -> Vec<Obs> {
    let silent = |i: usize| rounds[i] == Obs::Timeout;
    let rescue: Vec<usize> = (0..rounds.len())
        .filter(|&i| silent(i) && matches!(internet.get(i), Some(Obs::Rtt(_))))
        .collect();
    let all_silent = !rounds.is_empty() && (0..rounds.len()).all(silent);
    let targets: Vec<usize> = if all_silent {
        (0..rounds.len()).collect()
    } else {
        rescue.clone()
    };
    let Some((&first, rest)) = targets.split_first() else {
        return rounds;
    };
    for &i in &rescue {
        rounds[i] = Obs::Missing;
    }
    let addrs: Vec<SocketAddr> = TCP_PORTS
        .iter()
        .map(|p| SocketAddr::new(gateway, *p))
        .collect();
    // TCP silent too: those rounds record nothing, as in the monitor.
    let Some((port, rtt)) = tcp_any(cfg, prober, &addrs) else {
        return rounds;
    };
    for &i in &targets {
        rounds[i] = Obs::Missing;
    }
    rounds[first] = Obs::Rtt(rtt);
    let mut misses = 0;
    for &i in rest {
        match reply_rtt(&prober.tcp_connect(port, cfg.probe_timeout)) {
            Some(r) => {
                rounds[i] = Obs::Rtt(r);
                misses = 0;
            }
            None => misses += 1,
        }
        if misses >= MAX_TCP_MISSES {
            break;
        }
    }
    rounds
}

/// Per round, every server is asked the same name at once and the best
/// answer counts, as in the monitor's tick. Rounds run `DNS_WAVE` at a time.
fn dns_rounds(cfg: &LiveConfig, prober: &dyn Prober, servers: &[IpAddr]) -> Vec<Obs> {
    let servers: Vec<IpAddr> = servers.iter().copied().take(MAX_DNS_SERVERS).collect();
    let round = |i: usize| {
        let name = DNS_NAMES[i % DNS_NAMES.len()];
        let obs: Vec<Obs> = thread::scope(|s| {
            let handles: Vec<_> = servers
                .iter()
                .map(|&server| {
                    s.spawn(move || to_obs(&prober.dns(server, name, cfg.probe_timeout), "dns"))
                })
                .collect();
            handles.into_iter().map(join).collect()
        });
        best(&obs)
    };
    let rounds: Vec<usize> = (0..DNS_ROUNDS).collect();
    rounds
        .chunks(DNS_WAVE)
        .flat_map(|wave| {
            thread::scope(|s| {
                let handles: Vec<_> = wave.iter().map(|&i| s.spawn(move || round(i))).collect();
                handles.into_iter().map(join).collect::<Vec<_>>()
            })
        })
        .collect()
}

fn join<T>(h: thread::ScopedJoinHandle<'_, T>) -> T {
    h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}

fn provider_addr(trace: &RouteTrace) -> Option<IpAddr> {
    trace
        .provider_hop()
        .and_then(|h| h.addr.as_deref())
        .and_then(|a| a.parse().ok())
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
            for layer in super::LAYER_ORDER {
                step(layer);
            }
            let ev = evidence(&EvidenceInput {
                burst: true,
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
    // A discovery trace without a provider hop means the hop is not
    // discoverable; do not trace again on every run. A detailed trace was
    // taken during an outage, so a missing provider hop there says nothing.
    let need_trace = known_hop.is_none()
        && deps
            .known_trace
            .as_ref()
            .is_none_or(RouteTrace::is_detailed);
    let start_bytes = (Instant::now(), link.bytes_total());

    struct Out {
        wifi: Vec<Obs>,
        router: Vec<Obs>,
        dns: Vec<Obs>,
        isp: Vec<Obs>,
        internet: Vec<Obs>,
        trace: Option<RouteTrace>,
        isp_hop_known: bool,
    }

    let out = thread::scope(|s| {
        let wifi = s.spawn(|| {
            let rounds = if iface.is_wifi {
                wifi_reads(cfg, link)
            } else {
                Vec::new()
            };
            step(Layer::Wifi);
            rounds
        });
        let a0 = s.spawn(|| ping_burst(cfg, prober, cfg.anchors[0], "internet"));
        let a1 = s.spawn(|| ping_burst(cfg, prober, cfg.anchors[1], "internet"));
        let router_icmp = s.spawn(|| gateway.map(|g| ping_burst(cfg, prober, g, "router")));
        let dns = s.spawn(|| {
            let r = dns_rounds(cfg, prober, &iface.dns_servers);
            step(Layer::Dns);
            r
        });
        let isp = s.spawn(|| {
            let (hop, trace) = if need_trace {
                let (_, hops) = trace_route(prober, &iface, cfg.anchors[0], 1);
                let trace = RouteTrace {
                    ts_ms: system_clock()(),
                    hops,
                };
                (provider_addr(&trace), Some(trace))
            } else {
                (known_hop, None)
            };
            let rounds = hop
                .map(|h| ping_burst(cfg, prober, h, "isp"))
                .unwrap_or_default();
            step(Layer::Isp);
            (rounds, hop.is_some(), trace)
        });

        let (a0, a1) = (join(a0), join(a1));
        let per_round: Vec<Obs> = a0.iter().zip(&a1).map(|(x, y)| best(&[*x, *y])).collect();
        let internet = internet_fallback(cfg, &deps.prober, per_round);
        step(Layer::Internet);
        let router = match (gateway, join(router_icmp)) {
            (Some(g), Some(icmp)) => router_rounds(cfg, &deps.prober, g, icmp, &internet),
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
    all.extend(throughput.and_then(|v| sample("", SampleKind::Throughput, 0, Obs::Rtt(v))));

    let ev = evidence(&EvidenceInput {
        burst: true,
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
fn internet_fallback(cfg: &LiveConfig, prober: &Arc<dyn Prober>, mut rounds: Vec<Obs>) -> Vec<Obs> {
    if rounds.iter().any(|o| matches!(o, Obs::Rtt(_))) {
        return rounds;
    }
    let addrs: Vec<SocketAddr> = cfg
        .anchors
        .iter()
        .map(|ip| SocketAddr::new(*ip, ANCHOR_TCP_PORT))
        .collect();
    if let Some((_, r)) = tcp_any(cfg, prober, &addrs) {
        rounds.fill(Obs::Rtt(r));
    }
    rounds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnose::{Confidence, Culprit, Judgement};
    use crate::net::iface::{IfaceError, IfaceInfo};
    use crate::net::isp::{HopRole, TraceHop};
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
            // Router down (nothing past it answers either): heavy traffic
            // would soften the verdict to Low confidence.
            let p = [
                ProbeKey::Icmp(ip("192.168.0.1"), 64),
                ProbeKey::Icmp(ip("1.1.1.1"), 64),
                ProbeKey::Icmp(ip("8.8.8.8"), 64),
                ProbeKey::Icmp(ip("203.0.113.9"), 64),
                ProbeKey::Dns(ip("192.168.0.1")),
            ]
            .into_iter()
            .fold(healthy(), |p, k| p.script(k, vec![ProbeResult::Timeout]));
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

    fn iface_with_dns(servers: &[&str]) -> IfaceInfo {
        IfaceInfo {
            dns_servers: servers.iter().map(|s| ip(s)).collect(),
            ..home(true)
        }
    }

    fn api_error() -> ProbeResult {
        ProbeResult::Error(crate::probe::WinApiError {
            call: "DnsQueryEx",
            code: 87,
        })
    }

    #[test]
    fn a_dead_secondary_dns_server_is_not_a_dns_failure() {
        // C2.1: per round the best server counts, as in the monitor.
        let p = healthy().script(
            ProbeKey::Dns(ip("192.168.0.53")),
            vec![ProbeResult::Timeout],
        );
        let d = deps(
            p,
            Ok(iface_with_dns(&["192.168.0.1", "192.168.0.53"])),
            wifi_link(),
            Some(trace_with_provider()),
        );
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(j(&v, Layer::Dns), Judgement::Good, "{v:?}");
        assert_eq!(v.culprit, Culprit::None, "{v:?}");
    }

    #[test]
    fn a_resolver_that_errors_is_missing_not_lost() {
        // C2.2: a link-local resolver without a scope id is a local error.
        let p = healthy().script(ProbeKey::Dns(ip("fe80::1")), vec![api_error()]);
        let d = deps(
            p,
            Ok(iface_with_dns(&["fe80::1", "192.168.0.1"])),
            wifi_link(),
            Some(trace_with_provider()),
        );
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(j(&v, Layer::Dns), Judgement::Good, "{v:?}");
        assert_eq!(v.culprit, Culprit::None, "{v:?}");
        // Only errors: nothing was measured, which is not a DNS failure.
        let p = healthy().script(ProbeKey::Dns(ip("192.168.0.1")), vec![api_error()]);
        let d = deps(p, Ok(home(true)), wifi_link(), Some(trace_with_provider()));
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(j(&v, Layer::Dns), Judgement::NoData, "{v:?}");
        assert_ne!(v.culprit, Culprit::Dns);
    }

    fn partial_router_icmp() -> FakeProber {
        // 2 of 6 echoes answered; the anchors answer every round.
        let t = ProbeResult::Timeout;
        let r = reply(2.0, "192.168.0.1");
        healthy().script(
            ProbeKey::Icmp(ip("192.168.0.1"), 64),
            vec![t.clone(), r.clone(), t.clone(), t.clone(), r, t],
        )
    }

    #[test]
    fn partial_router_icmp_loss_with_the_internet_fine_is_not_the_router() {
        // C2.3: a timeout in a round where an anchor answered is not loss.
        let d = deps(
            partial_router_icmp(),
            Ok(home(true)),
            wifi_link(),
            Some(trace_with_provider()),
        );
        let (v, _, _) = run(&cfg(), &d);
        assert_ne!(v.culprit, Culprit::Router, "{v:?}");
        assert_ne!(j(&v, Layer::Router), Judgement::Bad, "{v:?}");
        // With the router's web port answering, those rounds are measured.
        let p = partial_router_icmp().script(
            ProbeKey::Tcp("192.168.0.1:80".parse().unwrap()),
            vec![reply(3.0, "192.168.0.1")],
        );
        let d = deps(p, Ok(home(true)), wifi_link(), Some(trace_with_provider()));
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(j(&v, Layer::Router), Judgement::Good, "{v:?}");
        assert_eq!(v.culprit, Culprit::None, "{v:?}");
    }

    fn router_only_trace(incident: bool) -> RouteTrace {
        RouteTrace {
            ts_ms: 0,
            hops: vec![TraceHop {
                ttl: 1,
                addr: Some("192.168.0.1".into()),
                rtt_ms: Some(2.0),
                loss_pct: incident.then_some(0.0),
                role: HopRole::Router,
            }],
        }
    }

    fn traceable() -> FakeProber {
        healthy()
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
            )
    }

    #[test]
    fn an_incident_trace_without_a_provider_hop_is_traced_again() {
        // I1: the outage's own trace saw nothing past the router.
        let d = deps(
            traceable(),
            Ok(home(true)),
            wifi_link(),
            Some(router_only_trace(true)),
        );
        let (v, t, _) = run(&cfg(), &d);
        let t = t.expect("traced again");
        assert!(t.hops.iter().any(|h| h.role == HopRole::Provider));
        assert_eq!(j(&v, Layer::Isp), Judgement::Good, "{v:?}");
        assert_eq!((v.culprit, v.confidence), (Culprit::None, Confidence::High));
    }

    #[test]
    fn a_discovery_trace_without_a_provider_hop_is_not_traced_every_run() {
        let d = deps(
            traceable(),
            Ok(home(true)),
            wifi_link(),
            Some(router_only_trace(false)),
        );
        let (v, t, _) = run(&cfg(), &d);
        assert!(t.is_none(), "the hop really is undiscoverable");
        assert_eq!(j(&v, Layer::Isp), Judgement::NotUsed, "{v:?}");
        assert_eq!((v.culprit, v.confidence), (Culprit::None, Confidence::High));
    }

    fn timeouts(keys: &[ProbeKey]) -> impl FnOnce(FakeProber) -> FakeProber + '_ {
        move |p| {
            keys.iter()
                .fold(p, |p, k| p.script(k.clone(), vec![ProbeResult::Timeout]))
        }
    }

    #[test]
    fn a_router_that_ignores_pings_is_not_blamed_when_the_internet_is_down_too() {
        // R1: router silent on ICMP but its web port answers; both anchors
        // are silent on every probe. The router is reachable.
        let silent = [
            ProbeKey::Icmp(ip("192.168.0.1"), 64),
            ProbeKey::Icmp(ip("1.1.1.1"), 64),
            ProbeKey::Icmp(ip("8.8.8.8"), 64),
            ProbeKey::Icmp(ip("203.0.113.9"), 64),
        ];
        let p = timeouts(&silent)(healthy()).script(
            ProbeKey::Tcp("192.168.0.1:443".parse().unwrap()),
            vec![reply(3.0, "192.168.0.1")],
        );
        let d = deps(p, Ok(home(true)), wifi_link(), Some(trace_with_provider()));
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(j(&v, Layer::Router), Judgement::Good, "{v:?}");
        assert_eq!(v.culprit, Culprit::Provider, "{v:?}");
        // No provider hop known: the internet is named, not the router.
        let p = timeouts(&silent[..3])(healthy()).script(
            ProbeKey::Tcp("192.168.0.1:443".parse().unwrap()),
            vec![reply(3.0, "192.168.0.1")],
        );
        let d = deps(
            p,
            Ok(home(true)),
            wifi_link(),
            Some(router_only_trace(false)),
        );
        let (v, _, _) = run(&cfg(), &d);
        assert_eq!(v.culprit, Culprit::BeyondRouter, "{v:?}");
    }

    #[test]
    fn three_lost_pings_in_a_row_in_a_short_burst_are_not_bad() {
        // R2: 3 in a row out of 20 (15%) is not a failed layer in a 5 s burst.
        let t = ProbeResult::Timeout;
        let mut seq = vec![t.clone(), t.clone(), t];
        seq.extend((0..17).map(|_| reply(2.0, "192.168.0.1")));
        let mut anchors = vec![ProbeResult::Timeout; 3];
        anchors.extend((0..17).map(|_| reply(10.0, "1.1.1.1")));
        let p = healthy()
            .script(ProbeKey::Icmp(ip("192.168.0.1"), 64), seq)
            .script(ProbeKey::Icmp(ip("1.1.1.1"), 64), anchors.clone())
            .script(ProbeKey::Icmp(ip("8.8.8.8"), 64), anchors);
        let cfg = LiveConfig { pings: 20, ..cfg() };
        let d = deps(p, Ok(home(true)), wifi_link(), Some(trace_with_provider()));
        let (v, _, _) = run(&cfg, &d);
        assert_ne!(j(&v, Layer::Router), Judgement::Bad, "{v:?}");
    }

    /// Counts DNS queries and lets chosen ones time out; each takes `delay`.
    struct CountingDns {
        inner: FakeProber,
        calls: AtomicU32,
        lose: fn(u32) -> bool,
        delay: Duration,
    }

    impl Prober for CountingDns {
        fn icmp(&self, t: IpAddr, ttl: u8, to: Duration) -> ProbeResult {
            self.inner.icmp(t, ttl, to)
        }
        fn tcp_connect(&self, a: std::net::SocketAddr, to: Duration) -> ProbeResult {
            self.inner.tcp_connect(a, to)
        }
        fn dns(&self, s: IpAddr, n: &str, to: Duration) -> ProbeResult {
            let i = self.calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            if (self.lose)(i) {
                ProbeResult::Timeout
            } else {
                self.inner.dns(s, n, to)
            }
        }
    }

    fn dns_run(lose: fn(u32) -> bool, delay: Duration) -> (Verdict, u32, Duration) {
        let prober = Arc::new(CountingDns {
            inner: healthy(),
            calls: AtomicU32::new(0),
            lose,
            delay,
        });
        let d = LiveDeps {
            prober: prober.clone(),
            link: wifi_link(),
            iface: Arc::new(FixedIface(Ok(home(true)))),
            known_trace: Some(trace_with_provider()),
        };
        let start = Instant::now();
        let (v, _, _) = run(&cfg(), &d);
        (v, prober.calls.load(Ordering::SeqCst), start.elapsed())
    }

    #[test]
    fn dns_asks_twelve_rounds_and_two_lost_are_not_bad() {
        // R2: 2 of 12 lost (17%) is not Bad (6 rounds would make it 33%).
        let (v, calls, _) = dns_run(|i| i < 2, Duration::ZERO);
        assert_eq!(calls, 12);
        assert_ne!(j(&v, Layer::Dns), Judgement::Bad, "{v:?}");
    }

    #[test]
    fn dns_fully_silent_is_bad_and_stays_inside_the_time_budget() {
        // R2: every round lost is 100% loss, still Bad. 12 rounds at 150 ms
        // each would take 1.8 s one after another; they run in waves.
        let (v, calls, took) = dns_run(|_| true, Duration::from_millis(150));
        assert_eq!(calls, 12);
        assert_eq!(j(&v, Layer::Dns), Judgement::Bad, "{v:?}");
        assert!(took < Duration::from_millis(1200), "took {took:?}");
    }

    #[test]
    fn an_anchor_behind_silent_hops_leaves_the_isp_layer_not_used() {
        // R3: router -> silent -> silent -> anchor. The anchor is the
        // internet, not the provider's hop.
        let p = healthy()
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 1),
                vec![ProbeResult::TtlExpired {
                    rtt_ms: 2.0,
                    from: ip("192.168.0.1"),
                }],
            )
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 4),
                vec![reply(10.0, "1.1.1.1")],
            );
        let d = deps(p, Ok(home(true)), wifi_link(), None);
        let (v, t, _) = run(&cfg(), &d);
        assert!(t.expect("traced").provider_hop().is_none());
        assert_eq!(j(&v, Layer::Isp), Judgement::NotUsed, "{v:?}");
    }

    #[test]
    fn failed_wifi_reads_are_not_counted() {
        // Minor 4: as the monitor, a failed signal read is no reading.
        let link = wifi_link();
        *link.wifi.lock().unwrap() = Err(WifiUnavailable::LocationOff);
        let d = deps(healthy(), Ok(home(true)), link, Some(trace_with_provider()));
        let (v, _, _) = run(&cfg(), &d);
        let wifi = v.layers.iter().find(|r| r.layer == Layer::Wifi).unwrap();
        assert_eq!(wifi.judgement, Judgement::NoData);
        assert_eq!(
            wifi.evidence,
            "Only 0 readings in this period, too few to judge."
        );
    }

    /// Wi-Fi reads played in order (the last repeats), counting every read.
    struct ScriptedLink {
        reads: Mutex<std::collections::VecDeque<Result<WifiLink, WifiUnavailable>>>,
        calls: AtomicU32,
    }

    impl ScriptedLink {
        fn new(reads: Vec<Result<WifiLink, WifiUnavailable>>) -> Arc<Self> {
            Arc::new(Self {
                reads: Mutex::new(reads.into()),
                calls: AtomicU32::new(0),
            })
        }
    }

    impl LinkReader for ScriptedLink {
        fn wifi(&self) -> Result<WifiLink, WifiUnavailable> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut q = self.reads.lock().unwrap();
            if q.len() > 1 {
                q.pop_front().unwrap()
            } else {
                q.front().cloned().unwrap()
            }
        }
        fn bytes_total(&self) -> Option<u64> {
            Some(1000)
        }
    }

    fn signal() -> Result<WifiLink, WifiUnavailable> {
        Ok(WifiLink {
            ssid: None,
            rssi_dbm: -60,
            link_mbps: None,
        })
    }

    fn with_link(link: Arc<ScriptedLink>, iface: Result<IfaceInfo, IfaceError>) -> LiveDeps {
        LiveDeps {
            prober: Arc::new(healthy()),
            link,
            iface: Arc::new(FixedIface(iface)),
            known_trace: Some(trace_with_provider()),
        }
    }

    #[test]
    fn one_failed_signal_read_is_read_again() {
        // A single failed RSSI read must not leave 5 readings (too few to
        // judge), which would make every verdict on this PC "Not sure".
        let link = ScriptedLink::new(vec![signal(), Err(WifiUnavailable::LocationOff), signal()]);
        let (v, _, _) = run(&cfg(), &with_link(link.clone(), Ok(home(true))));
        assert_eq!(j(&v, Layer::Wifi), Judgement::Good, "{v:?}");
        assert_eq!((v.culprit, v.confidence), (Culprit::None, Confidence::High));
        assert_eq!(
            link.calls.load(Ordering::SeqCst),
            7,
            "6 good reads, 1 retry"
        );
    }

    #[test]
    fn signal_reads_that_keep_failing_stop_at_ten_attempts() {
        let link = ScriptedLink::new(vec![Err(WifiUnavailable::LocationOff)]);
        let (v, _, _) = run(&cfg(), &with_link(link.clone(), Ok(home(true))));
        assert_eq!(j(&v, Layer::Wifi), Judgement::NoData, "{v:?}");
        assert_eq!(link.calls.load(Ordering::SeqCst), 10);
    }

    #[test]
    fn an_adapter_state_is_not_retried() {
        // Not joined, no adapter or the WLAN service stopped is a state, not
        // a failed read: one read is enough.
        for err in [
            WifiUnavailable::NotConnected,
            WifiUnavailable::NoAdapter,
            WifiUnavailable::ServiceStopped,
        ] {
            let link = ScriptedLink::new(vec![Err(err)]);
            run(&cfg(), &with_link(link.clone(), Ok(home(true))));
            assert_eq!(link.calls.load(Ordering::SeqCst), 1, "{err:?}");
        }
        // Wi-Fi off still takes the PC path and blames the Wi-Fi.
        let link = ScriptedLink::new(vec![Err(WifiUnavailable::NotConnected)]);
        let (v, _, _) = run(
            &cfg(),
            &with_link(link.clone(), Err(IfaceError::NoDefaultInterface)),
        );
        assert_eq!(v.culprit, Culprit::Wifi, "{v:?}");
        assert_eq!(link.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn progress_reaches_six_when_the_pc_is_not_connected() {
        let d = deps(
            healthy(),
            Err(IfaceError::NoDefaultInterface),
            Arc::new(FakeLinkReader::new()),
            None,
        );
        let seen = Mutex::new(Vec::new());
        run_now(&cfg(), &d, None, &|p: Progress| {
            seen.lock().unwrap().push(p.done)
        });
        assert_eq!(*seen.lock().unwrap(), vec![1, 2, 3, 4, 5, 6]);
    }

    /// Logs TCP connects to the anchors next to progress steps.
    struct Logged {
        inner: FakeProber,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Prober for Logged {
        fn icmp(&self, t: IpAddr, ttl: u8, to: Duration) -> ProbeResult {
            self.inner.icmp(t, ttl, to)
        }
        fn tcp_connect(&self, a: std::net::SocketAddr, to: Duration) -> ProbeResult {
            let r = self.inner.tcp_connect(a, to);
            if a.port() == ANCHOR_TCP_PORT {
                self.log.lock().unwrap().push("anchor-tcp".into());
            }
            r
        }
        fn dns(&self, s: IpAddr, n: &str, to: Duration) -> ProbeResult {
            self.inner.dns(s, n, to)
        }
    }

    #[test]
    fn internet_progress_comes_after_the_tcp_fallback() {
        let inner = healthy()
            .script(
                ProbeKey::Icmp(ip("1.1.1.1"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Icmp(ip("8.8.8.8"), 64),
                vec![ProbeResult::Timeout],
            )
            .script(
                ProbeKey::Tcp("1.1.1.1:443".parse().unwrap()),
                vec![reply(15.0, "1.1.1.1")],
            );
        let log = Arc::new(Mutex::new(Vec::new()));
        let d = LiveDeps {
            prober: Arc::new(Logged {
                inner,
                log: Arc::clone(&log),
            }),
            link: wifi_link(),
            iface: Arc::new(FixedIface(Ok(home(true)))),
            known_trace: Some(trace_with_provider()),
        };
        let (v, _) = run_now(&cfg(), &d, None, &|p: Progress| {
            log.lock().unwrap().push(format!("{:?}", p.step))
        });
        assert_eq!(j(&v, Layer::Internet), Judgement::Good, "{v:?}");
        let log = log.lock().unwrap();
        let tcp = log
            .iter()
            .position(|s| s == "anchor-tcp")
            .expect("fallback ran");
        let step = log.iter().position(|s| s == "Internet").expect("step sent");
        assert!(tcp < step, "{log:?}");
    }

    // ---- Parity: the monitor's ticks and the live test judge alike ----

    /// Judges `rounds` monitor ticks from `prober` the way stored incidents are.
    fn monitor_judgements(
        prober: FakeProber,
        iface: &IfaceInfo,
        rounds: usize,
    ) -> Vec<(Layer, Judgement)> {
        use crate::monitor::tick::{run_tick, NetCtx, Probes};
        use crate::monitor::ProbeExec;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mcfg = MonitorConfig {
            probe_exec: ProbeExec::Inline,
            ..MonitorConfig::default()
        };
        let mut ctx = NetCtx::from_iface(iface, 0, 1).unwrap();
        ctx.isp_hop = Some(ip("203.0.113.9"));
        let probes = Probes {
            prober: Arc::new(prober),
            link: wifi_link(),
        };
        let mut samples = Vec::new();
        for i in 0..rounds {
            let (_, s) = rt.block_on(run_tick(&mcfg, &mut ctx, &probes, i as i64 * 5_000));
            samples.extend(s);
        }
        let ev = evidence(&EvidenceInput {
            burst: false,
            samples: &samples,
            rollups: &[],
            thresholds: Thresholds::default(),
            is_wifi: iface.is_wifi,
            isp_hop_known: true,
            vpn: false,
            peak_throughput_7d: None,
            pc: PcFacts {
                connected: true,
                ..PcFacts::default()
            },
        });
        ev.layers.iter().map(|f| (f.layer, f.judgement)).collect()
    }

    fn live_judgements(prober: FakeProber, iface: &IfaceInfo) -> Vec<(Layer, Judgement)> {
        let d = deps(
            prober,
            Ok(iface.clone()),
            wifi_link(),
            Some(trace_with_provider()),
        );
        let (v, _, _) = run(&cfg(), &d);
        v.layers.iter().map(|r| (r.layer, r.judgement)).collect()
    }

    #[test]
    fn live_and_monitor_judge_each_layer_alike() {
        let dead = |p: FakeProber, keys: &[ProbeKey]| {
            keys.iter()
                .fold(p, |p, k| p.script(k.clone(), vec![ProbeResult::Timeout]))
        };
        let icmp = |s: &str| ProbeKey::Icmp(ip(s), 64);
        type Scenario = (&'static str, fn() -> FakeProber, IfaceInfo);
        let scenarios: Vec<Scenario> = vec![
            ("healthy", healthy, home(true)),
            (
                "dead secondary DNS",
                || {
                    healthy().script(
                        ProbeKey::Dns(ip("192.168.0.53")),
                        vec![ProbeResult::Timeout],
                    )
                },
                iface_with_dns(&["192.168.0.1", "192.168.0.53"]),
            ),
            (
                "erroring resolver",
                || healthy().script(ProbeKey::Dns(ip("fe80::1")), vec![api_error()]),
                iface_with_dns(&["fe80::1", "192.168.0.1"]),
            ),
            (
                "partial router ICMP, TCP silent",
                partial_router_icmp,
                home(true),
            ),
            (
                "partial router ICMP, TCP answers",
                || {
                    partial_router_icmp().script(
                        ProbeKey::Tcp("192.168.0.1:80".parse().unwrap()),
                        vec![reply(3.0, "192.168.0.1")],
                    )
                },
                home(false),
            ),
            (
                "provider hop silent",
                || {
                    healthy().script(
                        ProbeKey::Icmp(ip("203.0.113.9"), 64),
                        vec![ProbeResult::Timeout],
                    )
                },
                home(true),
            ),
        ];
        for (name, make, iface) in scenarios {
            assert_eq!(
                live_judgements(make(), &iface),
                monitor_judgements(make(), &iface, 6),
                "{name}"
            );
        }
        // Everything down, including TCP.
        let all_dead = || {
            dead(
                healthy(),
                &[
                    icmp("192.168.0.1"),
                    icmp("1.1.1.1"),
                    icmp("8.8.8.8"),
                    icmp("203.0.113.9"),
                    ProbeKey::Dns(ip("192.168.0.1")),
                ],
            )
        };
        assert_eq!(
            live_judgements(all_dead(), &home(true)),
            monitor_judgements(all_dead(), &home(true), 6),
            "total outage"
        );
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
        // The internet answers through the router every round, so as in the
        // monitor a silent rescue round is no reading, not loss: one TCP
        // answer is too few to judge, and the router is never blamed.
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
        assert_eq!(j(&v, Layer::Router), Judgement::NoData, "{v:?}");
        assert_ne!(v.culprit, Culprit::Router);
        assert!(took < Duration::from_millis(1200), "took {took:?}");
        // 1 answered round + 3 misses; the 443 sibling is never retried.
        assert_eq!(prober.tcp_calls.load(Ordering::SeqCst), 4);
    }
}
