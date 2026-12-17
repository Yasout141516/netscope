//! One probe round: every layer, concurrently, mapped to observations and samples.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use super::detector::Tick;
use super::{MonitorConfig, ProbeExec};
use crate::model::{NetworkId, Obs, Sample, SampleKind};
use crate::net::iface::{fallback_network_id, network_id, network_label, IfaceInfo};
use crate::net::link::{throughput_bps, LinkReader};
use crate::probe::dns::DNS_NAMES;
use crate::probe::{ProbeResult, Prober};

/// TTL for direct pings (router, ISP hop, anchors).
pub const ICMP_TTL: u8 = 64;
/// Extra wait on top of the probe timeout before the outer timeout fires.
const SLACK: Duration = Duration::from_millis(500);

/// Outer bound for any single blocking read (probe, interface, link).
pub(crate) fn outer_limit(cfg: &MonitorConfig) -> Duration {
    cfg.probe_timeout + SLACK
}
const ICMP_FALLBACK_AFTER: u32 = 3;
const ICMP_RETRY_MS: i64 = 3_600_000;
pub(crate) const TCP_PORTS: [u16; 2] = [80, 443];
/// The anchors' port when ICMP to them is blocked.
pub(crate) const ANCHOR_TCP_PORT: u16 = 443;
pub(crate) const MAX_DNS_SERVERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouterMode {
    Icmp,
    Tcp(u16),
}

/// How the internet anchors are probed. `Tcp` lasts for the network episode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InternetMode {
    Icmp,
    Tcp,
}

/// What the probes of a tick need.
pub struct Probes {
    pub prober: Arc<dyn Prober>,
    pub link: Arc<dyn LinkReader>,
}

/// Per-network state the ticks carry along.
#[derive(Debug)]
pub struct NetCtx {
    pub network_id: NetworkId,
    pub label: String,
    pub vpn: bool,
    /// The default-route adapter is Wi-Fi; only then is the Wi-Fi link read.
    pub is_wifi: bool,
    pub adapter: String,
    pub gateway: Ipv4Addr,
    pub gateway_mac: Option<[u8; 6]>,
    /// The id came from the gateway IP and adapter because no MAC could be
    /// read. Such a network is never offered or stored as Home.
    pub identity_fallback: bool,
    pub isp_hop: Option<IpAddr>,
    pub dns_servers: Vec<IpAddr>,
    pub router_mode: RouterMode,
    pub internet_mode: InternetMode,
    pub prev_bytes: Option<(i64, u64)>,
    pub dns_index: usize,
    /// Bumped per network so stale ISP discoveries can be discarded.
    pub generation: u64,
    icmp_timeouts: u32,
    last_icmp_retry_ms: i64,
    /// Consecutive ticks where both anchors ignored ICMP but answered TCP.
    anchor_icmp_silent: u32,
}

impl NetCtx {
    /// `None` when the interface has no gateway, or the gateway's MAC is not
    /// known yet: a network id is never derived from a missing MAC.
    pub fn from_iface(info: &IfaceInfo, now_ms: i64, generation: u64) -> Option<NetCtx> {
        let mac = known_mac(info.gateway_mac)?;
        let id = network_id(mac, info.ssid.as_deref().unwrap_or(&info.adapter));
        Self::build(info, now_ms, generation, id, Some(mac))
    }

    /// For a gateway whose MAC stays unreadable: the id comes from the gateway
    /// IP and the adapter name. `None` only when there is no gateway.
    pub fn from_iface_without_mac(
        info: &IfaceInfo,
        now_ms: i64,
        generation: u64,
    ) -> Option<NetCtx> {
        let id = fallback_network_id(info.gateway?, &info.adapter);
        let mut ctx = Self::build(info, now_ms, generation, id, None)?;
        ctx.identity_fallback = true;
        Some(ctx)
    }

    fn build(
        info: &IfaceInfo,
        now_ms: i64,
        generation: u64,
        id: NetworkId,
        gateway_mac: Option<[u8; 6]>,
    ) -> Option<NetCtx> {
        let gateway = info.gateway?;
        let label = network_label(info.ssid.as_deref(), &id);
        Some(NetCtx {
            network_id: id,
            label,
            vpn: info.is_vpn,
            is_wifi: info.is_wifi,
            adapter: info.adapter.clone(),
            gateway,
            gateway_mac,
            identity_fallback: false,
            isp_hop: None,
            dns_servers: info.dns_servers.clone(),
            router_mode: RouterMode::Icmp,
            internet_mode: InternetMode::Icmp,
            prev_bytes: None,
            dns_index: 0,
            generation,
            icmp_timeouts: 0,
            last_icmp_retry_ms: now_ms,
            anchor_icmp_silent: 0,
        })
    }

    /// True when the gateway IP or the adapter changed, or the gateway MAC
    /// changed to a different known MAC. An unreadable MAC is not a change:
    /// the read fails exactly when the router is failing.
    pub fn differs(&self, info: &IfaceInfo) -> bool {
        let mac_changed = matches!(
            (known_mac(info.gateway_mac), self.gateway_mac),
            (Some(new), Some(old)) if new != old
        );
        info.gateway != Some(self.gateway) || info.adapter != self.adapter || mac_changed
    }
}

impl NetCtx {
    /// A fallback-identity network whose gateway MAC can be read now. It only
    /// takes over when a new episode starts, never mid-episode.
    pub fn mac_now_readable(&self, info: &IfaceInfo) -> bool {
        self.identity_fallback && known_mac(info.gateway_mac).is_some()
    }
}

/// A MAC that identifies something: not missing and not all zeros.
fn known_mac(mac: Option<[u8; 6]>) -> Option<[u8; 6]> {
    mac.filter(|m| *m != [0; 6])
}

impl ProbeExec {
    /// Runs a blocking closure. A panic inside it is re-raised here, so the
    /// task that called us panics and the supervisor restarts it. `None` only
    /// if the runtime cancelled the blocking task.
    pub(crate) async fn run<T, F>(self, f: F) -> Option<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        match self {
            ProbeExec::Blocking => match tokio::task::spawn_blocking(f).await {
                Ok(v) => Some(v),
                Err(e) => {
                    if e.is_panic() {
                        std::panic::resume_unwind(e.into_panic());
                    }
                    None
                }
            },
            #[cfg(test)]
            ProbeExec::Inline => Some(f()),
        }
    }
}

/// Picks this tick's DNS query name and advances the rotation.
pub(crate) fn next_dns_name(ctx: &mut NetCtx) -> &'static str {
    let name = DNS_NAMES[ctx.dns_index % DNS_NAMES.len()];
    ctx.dns_index = ctx.dns_index.wrapping_add(1);
    name
}

/// One probe on the blocking pool under the outer timeout.
async fn probe<F>(exec: ProbeExec, limit: Duration, f: F) -> ProbeResult
where
    F: FnOnce() -> ProbeResult + Send + 'static,
{
    match tokio::time::timeout(limit, exec.run(f)).await {
        Ok(Some(r)) => r,
        _ => ProbeResult::Timeout,
    }
}

/// One probe's observation. Errors and TTL-expired replies are `Missing`: a
/// local fault, not a quiet target. The live test uses the same mapping.
pub(crate) fn to_obs(r: &ProbeResult, what: &str) -> Obs {
    match r {
        ProbeResult::Reply { rtt_ms, .. } => Obs::Rtt(*rtt_ms),
        ProbeResult::Timeout => Obs::Timeout,
        ProbeResult::TtlExpired { from, .. } => {
            tracing::debug!(what, %from, "unexpected TTL-expired reply");
            Obs::Missing
        }
        ProbeResult::Error(e) => {
            tracing::debug!(what, error = %e, "probe error");
            Obs::Missing
        }
    }
}

/// Best RTT wins; `Timeout` only if every probe timed out; otherwise `Missing`.
pub(crate) fn best(obs: &[Obs]) -> Obs {
    let rtt = obs
        .iter()
        .filter_map(|o| match o {
            Obs::Rtt(v) => Some(*v),
            _ => None,
        })
        .min_by(|a, b| a.total_cmp(b));
    match rtt {
        Some(v) => Obs::Rtt(v),
        None if !obs.is_empty() && obs.iter().all(|o| matches!(o, Obs::Timeout)) => Obs::Timeout,
        None => Obs::Missing,
    }
}

/// TCP connects to `addrs`, all at once. The reply on the earliest address
/// in `addrs` order wins, with its RTT; `None` when nothing answered.
async fn tcp_any(
    exec: ProbeExec,
    limit: Duration,
    timeout: Duration,
    prober: &Arc<dyn Prober>,
    addrs: Vec<SocketAddr>,
) -> Option<(SocketAddr, f64)> {
    let handles: Vec<_> = addrs
        .into_iter()
        .map(|addr| {
            let p = Arc::clone(prober);
            let h = tokio::spawn(probe(exec, limit, move || p.tcp_connect(addr, timeout)));
            (addr, h)
        })
        .collect();
    let mut found = None;
    for (addr, h) in handles {
        match h.await {
            Ok(ProbeResult::Reply { rtt_ms, .. }) if found.is_none() => {
                found = Some((addr, rtt_ms))
            }
            Ok(_) => {}
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            Err(_) => {}
        }
    }
    found
}

/// The stored sample for an observation; `Missing` stores nothing.
pub(crate) fn sample(id: &str, kind: SampleKind, ts_ms: i64, obs: Obs) -> Option<Sample> {
    let (value, ok) = match obs {
        Obs::Rtt(v) => (Some(v), true),
        Obs::Timeout => (None, false),
        Obs::Missing => return None,
    };
    Some(Sample {
        network_id: id.to_string(),
        kind,
        ts_ms,
        value,
        ok,
    })
}

struct RouterRound {
    result: ProbeResult,
    /// True when `result` came from an ICMP echo.
    via_icmp: bool,
}

async fn router_round(
    exec: ProbeExec,
    limit: Duration,
    timeout: Duration,
    prober: Arc<dyn Prober>,
    gateway: Ipv4Addr,
    mode: RouterMode,
    retry_icmp: bool,
) -> RouterRound {
    let gw = IpAddr::V4(gateway);
    if let RouterMode::Tcp(port) = mode {
        if retry_icmp {
            let p = Arc::clone(&prober);
            let r = probe(exec, limit, move || p.icmp(gw, ICMP_TTL, timeout)).await;
            if matches!(r, ProbeResult::Reply { .. }) {
                return RouterRound {
                    result: r,
                    via_icmp: true,
                };
            }
        }
        let addr = SocketAddr::new(gw, port);
        let result = probe(exec, limit, move || prober.tcp_connect(addr, timeout)).await;
        return RouterRound {
            result,
            via_icmp: false,
        };
    }
    let result = probe(exec, limit, move || prober.icmp(gw, ICMP_TTL, timeout)).await;
    RouterRound {
        result,
        via_icmp: true,
    }
}

async fn spawn_probe_group(
    exec: ProbeExec,
    limit: Duration,
    timeout: Duration,
    prober: &Arc<dyn Prober>,
    servers: Vec<IpAddr>,
    name: &'static str,
) -> Vec<Obs> {
    let handles: Vec<_> = servers
        .into_iter()
        .map(|server| {
            let p = Arc::clone(prober);
            tokio::spawn(probe(exec, limit, move || p.dns(server, name, timeout)))
        })
        .collect();
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        match h.await {
            Ok(r) => out.push(to_obs(&r, "dns")),
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            Err(_) => out.push(Obs::Missing),
        }
    }
    out
}

/// Probes every layer once. `now_ms` stamps the tick and its samples.
pub async fn run_tick(
    cfg: &MonitorConfig,
    ctx: &mut NetCtx,
    probes: &Probes,
    now_ms: i64,
) -> (Tick, Vec<Sample>) {
    let exec = cfg.probe_exec;
    let timeout = cfg.probe_timeout;
    let limit = outer_limit(cfg);
    let name = next_dns_name(ctx);
    let mode = ctx.router_mode;
    let retry_icmp = matches!(mode, RouterMode::Tcp(_))
        && now_ms.saturating_sub(ctx.last_icmp_retry_ms) >= ICMP_RETRY_MS;

    let router = router_round(
        exec,
        limit,
        timeout,
        Arc::clone(&probes.prober),
        ctx.gateway,
        mode,
        retry_icmp,
    );
    let isp = async {
        match ctx.isp_hop {
            Some(hop) => {
                let p = Arc::clone(&probes.prober);
                let r = probe(exec, limit, move || p.icmp(hop, ICMP_TTL, timeout)).await;
                to_obs(&r, "isp")
            }
            None => Obs::Missing,
        }
    };
    let internet_mode = ctx.internet_mode;
    let anchor = |ip: IpAddr| {
        let p = Arc::clone(&probes.prober);
        async move {
            match internet_mode {
                InternetMode::Icmp => {
                    probe(exec, limit, move || p.icmp(ip, ICMP_TTL, timeout)).await
                }
                InternetMode::Tcp => {
                    let addr = SocketAddr::new(ip, ANCHOR_TCP_PORT);
                    probe(exec, limit, move || p.tcp_connect(addr, timeout)).await
                }
            }
        }
    };
    let dns = spawn_probe_group(
        exec,
        limit,
        timeout,
        &probes.prober,
        ctx.dns_servers
            .iter()
            .copied()
            .take(MAX_DNS_SERVERS)
            .collect(),
        name,
    );
    let link = Arc::clone(&probes.link);
    // On a wired network a connected Wi-Fi adapter is not on the path.
    let read_wifi = ctx.is_wifi;
    let link_read = async {
        let read = move || {
            let wifi = read_wifi.then(|| link.wifi().ok()).flatten();
            (wifi, link.bytes_total())
        };
        tokio::time::timeout(limit, exec.run(read))
            .await
            .unwrap_or_else(|_| {
                tracing::warn!("link read timed out");
                None
            })
    };

    let (router, isp, a, b, dns_obs, link_res) = tokio::join!(
        router,
        isp,
        anchor(cfg.anchors[0]),
        anchor(cfg.anchors[1]),
        dns,
        link_read
    );

    let mut internet = best(&[to_obs(&a, "internet"), to_obs(&b, "internet")]);
    if internet_mode == InternetMode::Icmp {
        if matches!(internet, Obs::Timeout) {
            // Some networks block outbound ICMP while browsing works: ask the
            // anchors over TCP on the same tick before calling it a loss.
            let addrs = cfg
                .anchors
                .iter()
                .map(|ip| SocketAddr::new(*ip, ANCHOR_TCP_PORT))
                .collect();
            match tcp_any(exec, limit, timeout, &probes.prober, addrs).await {
                Some((_, rtt_ms)) => {
                    internet = Obs::Rtt(rtt_ms);
                    ctx.anchor_icmp_silent = ctx.anchor_icmp_silent.saturating_add(1);
                    if ctx.anchor_icmp_silent >= ICMP_FALLBACK_AFTER {
                        tracing::info!("internet anchors ignore ICMP; checking them over TCP 443");
                        ctx.internet_mode = InternetMode::Tcp;
                    }
                }
                None => ctx.anchor_icmp_silent = 0,
            }
        } else {
            ctx.anchor_icmp_silent = 0;
        }
    }
    let mut router_obs = to_obs(&router.result, "router");

    if retry_icmp {
        ctx.last_icmp_retry_ms = now_ms;
        if router.via_icmp {
            tracing::info!("router answers ICMP again; switching back from TCP");
            ctx.router_mode = RouterMode::Icmp;
            ctx.icmp_timeouts = 0;
        }
    } else if mode == RouterMode::Icmp {
        match router.result {
            ProbeResult::Timeout => ctx.icmp_timeouts = ctx.icmp_timeouts.saturating_add(1),
            ProbeResult::Reply { .. } => ctx.icmp_timeouts = 0,
            _ => {}
        }
        if matches!(router_obs, Obs::Timeout) && matches!(internet, Obs::Rtt(_)) {
            // The internet answered through the router, so it is forwarding:
            // a silent ICMP echo is the router ignoring pings, not loss. Ask
            // it over TCP on this tick; if that is silent too, record nothing.
            router_obs = Obs::Missing;
            let gw = IpAddr::V4(ctx.gateway);
            let addrs = TCP_PORTS.iter().map(|p| SocketAddr::new(gw, *p)).collect();
            if let Some((addr, rtt_ms)) = tcp_any(exec, limit, timeout, &probes.prober, addrs).await
            {
                router_obs = Obs::Rtt(rtt_ms);
                if ctx.icmp_timeouts >= ICMP_FALLBACK_AFTER {
                    tracing::info!(
                        port = addr.port(),
                        "router ignores ICMP; monitoring it over TCP"
                    );
                    ctx.router_mode = RouterMode::Tcp(addr.port());
                    ctx.last_icmp_retry_ms = now_ms;
                }
            }
        }
    }

    let dns_obs = best(&dns_obs);
    let (wifi, bytes) = link_res.unwrap_or((None, None));
    let wifi_rssi = wifi.map(|w| w.rssi_dbm);

    let id = ctx.network_id.clone();
    let mut samples: Vec<Sample> = [
        (SampleKind::Router, router_obs),
        (SampleKind::Isp, isp),
        (SampleKind::Internet, internet),
        (SampleKind::Dns, dns_obs),
    ]
    .into_iter()
    .filter_map(|(k, o)| sample(&id, k, now_ms, o))
    .collect();
    if let Some(rssi) = wifi_rssi {
        samples.extend(sample(
            &id,
            SampleKind::WifiRssi,
            now_ms,
            Obs::Rtt(f64::from(rssi)),
        ));
    }
    if let Some(total) = bytes {
        if let Some(prev) = ctx.prev_bytes {
            if let Some(bps) = throughput_bps(prev, (now_ms, total)) {
                samples.extend(sample(&id, SampleKind::Throughput, now_ms, Obs::Rtt(bps)));
            }
        }
        ctx.prev_bytes = Some((now_ms, total));
    }

    let tick = Tick {
        ts_ms: now_ms,
        router: router_obs,
        isp,
        internet,
        dns: dns_obs,
        wifi_rssi,
    };
    (tick, samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::iface::IfaceInfo;

    fn ctx() -> NetCtx {
        NetCtx::from_iface(&IfaceInfo::test_default(), 0, 1).unwrap()
    }

    #[test]
    fn dns_names_rotate() {
        let mut c = ctx();
        let used: Vec<&str> = (0..25).map(|_| next_dns_name(&mut c)).collect();
        assert_eq!(&used[..20], &DNS_NAMES[..]);
        assert_eq!(&used[20..], &DNS_NAMES[..5]);
    }

    #[test]
    fn best_prefers_rtt_and_needs_all_timeouts_for_timeout() {
        assert_eq!(best(&[Obs::Timeout, Obs::Rtt(9.0)]), Obs::Rtt(9.0));
        assert_eq!(best(&[Obs::Rtt(12.0), Obs::Rtt(9.0)]), Obs::Rtt(9.0));
        assert_eq!(best(&[Obs::Timeout, Obs::Timeout]), Obs::Timeout);
        assert_eq!(best(&[Obs::Timeout, Obs::Missing]), Obs::Missing);
        assert_eq!(best(&[]), Obs::Missing);
    }

    #[test]
    fn differs_checks_gateway_mac_and_adapter() {
        let c = ctx();
        let mut i = IfaceInfo::test_default();
        assert!(!c.differs(&i));
        i.gateway_mac = Some([1; 6]);
        assert!(c.differs(&i));
        let mut i = IfaceInfo::test_default();
        i.adapter = "Ethernet".into();
        assert!(c.differs(&i));
        let mut i = IfaceInfo::test_default();
        i.gateway = Some(Ipv4Addr::new(10, 0, 0, 1));
        assert!(c.differs(&i));
    }

    #[test]
    fn unreadable_gateway_mac_is_not_a_network_change() {
        // The MAC read fails exactly when the router is failing; only a
        // different known MAC means a different network.
        let c = ctx();
        let mut i = IfaceInfo::test_default();
        i.gateway_mac = None;
        assert!(!c.differs(&i));
        i.gateway_mac = Some([0; 6]);
        assert!(!c.differs(&i));
        i.adapter = "Ethernet".into();
        assert!(c.differs(&i), "a different adapter still counts");
    }

    #[test]
    fn fallback_ctx_uses_gateway_and_adapter_and_ignores_a_late_mac() {
        let mut i = IfaceInfo::test_default();
        i.gateway_mac = None;
        let c = NetCtx::from_iface_without_mac(&i, 0, 1).unwrap();
        assert!(c.identity_fallback);
        assert_eq!(
            c.network_id,
            fallback_network_id(i.gateway.unwrap(), &i.adapter)
        );
        assert!(c.gateway_mac.is_none());
        // A MAC that shows up later is not a network change.
        i.gateway_mac = Some([1; 6]);
        assert!(!c.differs(&i));
        assert!(!NetCtx::from_iface(&i, 0, 1).unwrap().identity_fallback);
        assert!(c.mac_now_readable(&i));
        i.gateway = None;
        assert!(NetCtx::from_iface_without_mac(&i, 0, 1).is_none());
    }

    #[test]
    fn no_net_ctx_without_a_known_gateway_mac() {
        let mut i = IfaceInfo::test_default();
        i.gateway_mac = None;
        assert!(NetCtx::from_iface(&i, 0, 1).is_none());
        i.gateway_mac = Some([0; 6]);
        assert!(NetCtx::from_iface(&i, 0, 1).is_none());
    }
}
