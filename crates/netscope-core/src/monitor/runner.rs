//! The tick loop: network tracking, probing, detection and store writes.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;

use super::detector::{CloseReason, Detector, DetectorEvent};
use super::record;
use super::tick::{outer_limit, run_tick, NetCtx, Probes};
use super::{Clock, IfaceSource, MonitorConfig, MonitorDeps, MonitorEvent, ProbeExec, TickSummary};
use crate::model::{MonitorHealth, NetworkId};
use crate::net::iface::IfaceInfo;
use crate::net::isp::{trace_route, IspDiscovery, IspHop, RouteTrace, TraceHop};
use crate::probe::Prober;
use crate::store::{IncidentOp, StoreWriter, WriteBatch};

const ISP_RETRY_MS: i64 = 3_600_000;
/// Ticks that find a gateway but no readable MAC before the network gets a
/// fallback identity. Long enough to ride out a router outage's failed reads.
const MAC_WAIT_TICKS: u32 = 3;

/// Handles the supervisor shares with one run of the loop.
pub(crate) struct RunCtl {
    pub heartbeat: Arc<AtomicI64>,
    pub good_ticks: Arc<AtomicU32>,
    pub health: Arc<watch::Sender<MonitorHealth>>,
    pub shutdown: watch::Receiver<bool>,
}

/// Resolves when shutdown was requested (or the handle was dropped).
pub(crate) async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

/// Which background walk a result belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TraceKind {
    /// Hourly/ISP discovery: one probe per hop.
    Discovery,
    /// Detailed trace taken when an incident opens.
    Incident,
}

const INCIDENT_PROBES_PER_HOP: u8 = 3;

type TraceOutcome = Result<(IspDiscovery, Vec<TraceHop>), Box<dyn Any + Send>>;
type IspMsg = (u64, TraceKind, TraceOutcome);

struct Monitor {
    cfg: MonitorConfig,
    probes: Probes,
    iface: Arc<dyn IfaceSource>,
    store: Arc<StoreWriter>,
    clock: Clock,
    events: mpsc::Sender<MonitorEvent>,
    ctl: RunCtl,
    detector: Detector,
    /// Start of the incident the detector currently holds open, for record mode.
    open_start: Option<i64>,
    ctx: Option<NetCtx>,
    last_info: Option<IfaceInfo>,
    generation: u64,
    no_network: bool,
    /// Consecutive ticks that read a gateway without a MAC while waiting.
    mac_waits: u32,
    discovering: bool,
    /// Generation of the network whose incident trace is still walking.
    incident_trace_gen: Option<u64>,
    isp_retry_at: Option<i64>,
    isp_tx: mpsc::UnboundedSender<IspMsg>,
    #[cfg(test)]
    stall: Option<Arc<tokio::sync::Notify>>,
}

impl Drop for Monitor {
    /// A crash, an unexpected exit or a stop during backoff must not leave an
    /// incident open. Closing twice is harmless: the detector only closes once
    /// and the store ignores a Close with nothing open.
    fn drop(&mut self) {
        let events = self
            .detector
            .close_now((self.clock)(), CloseReason::Shutdown);
        if let Some(ctx) = &self.ctx {
            let ops = incident_ops(&ctx.network_id, ctx.vpn, &events);
            if !ops.is_empty() {
                self.store.send(WriteBatch {
                    incidents: ops,
                    ..WriteBatch::default()
                });
            }
        }
    }
}

fn incident_ops(id: &NetworkId, vpn: bool, events: &[DetectorEvent]) -> Vec<IncidentOp> {
    events
        .iter()
        .filter_map(|e| match e {
            DetectorEvent::IncidentOpened { start_ms, worst } => Some(IncidentOp::Open {
                network_id: id.clone(),
                start_ms: *start_ms,
                worst: *worst,
                vpn,
            }),
            DetectorEvent::IncidentUpdated {
                worst,
                peak_loss_pct,
                peak_rtt_ms,
            } => Some(IncidentOp::Update {
                network_id: id.clone(),
                worst: *worst,
                peak_loss_pct: *peak_loss_pct,
                peak_rtt_ms: *peak_rtt_ms,
            }),
            DetectorEvent::IncidentClosed { end_ms, reason } => Some(IncidentOp::Close {
                network_id: id.clone(),
                end_ms: *end_ms,
                reason: *reason,
            }),
            DetectorEvent::StateChanged { .. } => None,
        })
        .collect()
}

impl Monitor {
    /// Drops the event when the channel is full; the monitor never blocks.
    fn emit(&self, ev: MonitorEvent) {
        if self.events.try_send(ev).is_err() {
            tracing::debug!("monitor event channel full or closed; dropping event");
        }
    }

    /// Record mode: after the batch carrying an `IncidentClosed` was sent,
    /// asks the writer to dump the incident with 10 minutes either side.
    fn record_closed(&mut self, id: &NetworkId, events: &[DetectorEvent]) {
        for e in events {
            match e {
                DetectorEvent::IncidentOpened { start_ms, .. } => self.open_start = Some(*start_ms),
                DetectorEvent::IncidentClosed { end_ms, .. } => {
                    let start = self.open_start.take().unwrap_or(*end_ms);
                    if let Some(dir) = &self.cfg.record_dir {
                        self.store.record_dump(
                            id,
                            start - record::PADDING_MS,
                            end_ms + record::PADDING_MS,
                            dir.clone(),
                        );
                    }
                }
                _ => {}
            }
        }
    }

    fn send_incident_events(&mut self, id: &NetworkId, events: Vec<DetectorEvent>) {
        let vpn = self.ctx.as_ref().is_some_and(|c| c.vpn);
        let ops = incident_ops(id, vpn, &events);
        if !ops.is_empty() {
            self.store.send(WriteBatch {
                incidents: ops,
                ..WriteBatch::default()
            });
        }
        self.record_closed(id, &events);
        for e in events {
            self.emit(MonitorEvent::Detector(e));
        }
    }

    fn enter_no_network(&mut self, why: &'static str) {
        if !self.no_network {
            self.no_network = true;
            tracing::warn!(why, "no usable network; monitor keeps waiting");
            self.emit(MonitorEvent::NoNetwork);
        }
        if let Some(ctx) = &mut self.ctx {
            // A byte-counter delta across the gap would be meaningless.
            ctx.prev_bytes = None;
        }
    }

    /// Re-reads the interface; handles first sight, a change, or no network.
    async fn refresh_network(&mut self, now: i64, from_tick: bool) {
        let iface = Arc::clone(&self.iface);
        let read = self.cfg.probe_exec.run(move || iface.current());
        let info = match tokio::time::timeout(outer_limit(&self.cfg), read).await {
            Ok(Some(Ok(i))) if i.gateway.is_some() => i,
            Ok(Some(Ok(_))) => {
                self.mac_waits = 0;
                return self.enter_no_network("no gateway");
            }
            Ok(Some(Err(e))) => {
                tracing::debug!(error = %e, "interface read failed");
                self.mac_waits = 0;
                return self.enter_no_network("interface read failed");
            }
            // Timed out (or cancelled): no answer is not "no network". Keep
            // the known network and its probes; only a read that finds no
            // gateway ends it.
            _ if self.ctx.is_some() && !self.no_network => {
                tracing::warn!("interface read timed out; keeping the current network");
                return;
            }
            _ => {
                tracing::warn!("interface read timed out with no known network");
                return self.enter_no_network("interface read timed out");
            }
        };
        let was_no_network = self.no_network;
        let changed = match &mut self.ctx {
            // A fallback network stays as it is for its episode; coming back
            // from a no-network spell it is re-evaluated with the MAC.
            Some(ctx)
                if !ctx.differs(&info) && !(was_no_network && ctx.mac_now_readable(&info)) =>
            {
                ctx.dns_servers = info.dns_servers.clone();
                self.last_info = Some(info);
                self.no_network = false;
                if was_no_network {
                    // Back on the same network: the UI was told "no network".
                    let ev = self.network_event();
                    self.emit(ev);
                }
                return;
            }
            Some(_) => true,
            None => false,
        };
        if changed {
            self.close_for_network_change(now);
        }
        self.start_network(info, now, from_tick).await;
    }

    fn close_for_network_change(&mut self, now: i64) {
        let events = self.detector.close_now(now, CloseReason::NetworkChanged);
        if let Some(old) = self.ctx.as_ref().map(|c| c.network_id.clone()) {
            self.send_incident_events(&old, events);
        }
        self.open_start = None;
        self.detector.reset();
    }

    /// Reads the SSID once per network episode; `None` on any failure.
    async fn latch_ssid(&self, info: &IfaceInfo) -> Option<String> {
        if !info.is_wifi {
            return None;
        }
        let link = Arc::clone(&self.probes.link);
        let read = self.cfg.probe_exec.run(move || link.wifi());
        match tokio::time::timeout(outer_limit(&self.cfg), read).await {
            Ok(Some(Ok(w))) => w.ssid,
            Ok(_) => None,
            Err(_) => {
                tracing::warn!("wifi read timed out while latching SSID");
                None
            }
        }
    }

    /// The `NetworkChanged` event for the current network.
    fn network_event(&self) -> MonitorEvent {
        match &self.ctx {
            Some(ctx) => MonitorEvent::NetworkChanged {
                network_id: Some(ctx.network_id.clone()),
                label: ctx.label.clone(),
                vpn: ctx.vpn,
                identity_fallback: ctx.identity_fallback,
            },
            None => MonitorEvent::NoNetwork,
        }
    }

    async fn start_network(&mut self, mut info: IfaceInfo, now: i64, from_tick: bool) {
        if info.ssid.is_none() {
            info.ssid = self.latch_ssid(&info).await;
        }
        self.generation += 1;
        let ctx = match NetCtx::from_iface(&info, now, self.generation) {
            Some(ctx) => ctx,
            None => {
                // No readable gateway MAC, so no MAC-based id. Probe nothing
                // for a few ticks: the read fails exactly when the router is
                // failing, and a guessed id would split the history.
                self.ctx = None;
                if from_tick {
                    self.mac_waits += 1;
                }
                match NetCtx::from_iface_without_mac(&info, now, self.generation)
                    .filter(|_| self.mac_waits >= MAC_WAIT_TICKS)
                {
                    Some(ctx) => {
                        tracing::info!(
                            "gateway MAC unreadable; using the gateway address as identity"
                        );
                        ctx
                    }
                    None => return self.enter_no_network("waiting for the router's identity"),
                }
            }
        };
        self.mac_waits = 0;
        tracing::info!(network = %ctx.network_id, label = %ctx.label, "network (re)started");
        self.ctx = Some(ctx);
        self.no_network = false;
        let ev = self.network_event();
        self.emit(ev);
        self.last_info = Some(info);
        self.launch_discovery();
    }

    /// Never blocks the caller (except under the test-only inline executor).
    fn launch_discovery(&mut self) {
        let Some(ctx) = &self.ctx else { return };
        let generation = ctx.generation;
        self.discovering = true;
        self.isp_retry_at = None;
        self.launch_trace(generation, TraceKind::Discovery, 1);
    }

    /// Runs `trace_route` in the background and sends the result back through
    /// the generation check. Never blocks the caller (except under the
    /// test-only inline executor).
    fn launch_trace(&mut self, generation: u64, kind: TraceKind, probes_per_hop: u8) {
        let Some(info) = self.last_info.clone() else {
            return;
        };
        let prober: Arc<dyn Prober> = Arc::clone(&self.probes.prober);
        let anchor = self.cfg.anchors[0];
        match self.cfg.probe_exec {
            ProbeExec::Blocking => {
                let tx = self.isp_tx.clone();
                tokio::spawn(async move {
                    let r = tokio::task::spawn_blocking(move || {
                        trace_route(&*prober, &info, anchor, probes_per_hop)
                    })
                    .await;
                    let outcome = match r {
                        Ok(d) => Ok(d),
                        Err(e) if e.is_panic() => Err(e.into_panic()),
                        Err(_) => return,
                    };
                    let _ = tx.send((generation, kind, outcome));
                });
            }
            #[cfg(test)]
            ProbeExec::Inline => {
                let d = trace_route(&*prober, &info, anchor, probes_per_hop);
                let now = (self.clock)();
                self.apply_trace(generation, kind, d, now);
            }
        }
    }

    /// One detailed trace per opened incident, never on a fallback-id network.
    fn trace_for_opened_incident(&mut self, events: &[DetectorEvent]) {
        let opened = events
            .iter()
            .any(|e| matches!(e, DetectorEvent::IncidentOpened { .. }));
        let Some(ctx) = &self.ctx else { return };
        if opened && !ctx.identity_fallback && self.incident_trace_gen != Some(ctx.generation) {
            let generation = ctx.generation;
            self.incident_trace_gen = Some(generation);
            self.launch_trace(generation, TraceKind::Incident, INCIDENT_PROBES_PER_HOP);
        }
    }

    fn apply_trace(
        &mut self,
        generation: u64,
        kind: TraceKind,
        (d, hops): (IspDiscovery, Vec<TraceHop>),
        now: i64,
    ) {
        if kind == TraceKind::Incident && self.incident_trace_gen == Some(generation) {
            self.incident_trace_gen = None;
        }
        let Some(ctx) = &mut self.ctx else { return };
        if ctx.generation != generation {
            tracing::debug!("discarding route trace from an older network");
            return;
        }
        self.store
            .record_trace(&ctx.network_id, RouteTrace { ts_ms: now, hops });
        if kind == TraceKind::Discovery {
            self.apply_isp(generation, d, now);
        }
    }

    fn apply_isp(&mut self, generation: u64, d: IspDiscovery, now: i64) {
        let Some(ctx) = &mut self.ctx else { return };
        if ctx.generation != generation {
            tracing::debug!("discarding ISP discovery from an older network");
            return;
        }
        self.discovering = false;
        tracing::info!(hop = ?d.hop, first_public = ?d.first_public, "ISP hop discovery finished");
        match d.hop {
            IspHop::Hop(ip) => ctx.isp_hop = Some(ip),
            IspHop::Unavailable => {
                ctx.isp_hop = None;
                self.isp_retry_at = Some(now + ISP_RETRY_MS);
            }
        }
    }

    fn on_isp_msg(&mut self, msg: IspMsg, now: i64) {
        match msg {
            (generation, kind, Ok(d)) => self.apply_trace(generation, kind, d, now),
            (_, _, Err(payload)) => std::panic::resume_unwind(payload),
        }
    }

    fn maybe_retry_isp(&mut self, now: i64) {
        let due = self.isp_retry_at.is_some_and(|t| now >= t);
        let missing = self.ctx.as_ref().is_some_and(|c| c.isp_hop.is_none());
        if due && missing && !self.discovering {
            self.launch_discovery();
        }
    }

    async fn tick(&mut self) {
        let now = (self.clock)();
        #[cfg(test)]
        if let Some(n) = self.stall.take() {
            n.notified().await;
        }
        self.refresh_network(now, true).await;
        self.maybe_retry_isp(now);
        if !self.no_network {
            self.probe_and_store(now).await;
        }
        self.ctl.heartbeat.store((self.clock)(), Ordering::SeqCst);
        self.ctl.good_ticks.fetch_add(1, Ordering::SeqCst);
        self.ctl.health.send_if_modified(|h| {
            if *h == MonitorHealth::Running {
                false
            } else {
                *h = MonitorHealth::Running;
                true
            }
        });
    }

    async fn probe_and_store(&mut self, now: i64) {
        let Some(ctx) = self.ctx.as_mut() else { return };
        let (tick, samples) = run_tick(&self.cfg, ctx, &self.probes, now).await;
        let id = ctx.network_id.clone();
        let label = ctx.label.clone();
        let events = self.detector.observe(&tick);
        let states = self.detector.states();
        let values: BTreeMap<_, _> = samples.iter().map(|s| (s.kind, s.value)).collect();
        self.store.send(WriteBatch {
            samples,
            state: Some((id.clone(), now, states.clone())),
            incidents: incident_ops(&id, ctx.vpn, &events),
            network_seen: Some((id.clone(), label, now)),
        });
        self.record_closed(&id, &events);
        self.trace_for_opened_incident(&events);
        for e in events {
            self.emit(MonitorEvent::Detector(e));
        }
        self.emit(MonitorEvent::Tick(TickSummary {
            network_id: id,
            ts_ms: now,
            states,
            values,
        }));
    }

    async fn shutdown(&mut self) {
        let now = (self.clock)();
        let events = self.detector.close_now(now, CloseReason::Shutdown);
        if let Some(id) = self.ctx.as_ref().map(|c| c.network_id.clone()) {
            self.send_incident_events(&id, events);
        }
        let store = Arc::clone(&self.store);
        let _ = self.cfg.probe_exec.run(move || store.flush()).await;
    }
}

/// Runs until shutdown. Panics (deliberately re-raised from probe panics)
/// propagate to the supervisor.
pub(crate) async fn run(
    cfg: MonitorConfig,
    deps: MonitorDeps,
    events: mpsc::Sender<MonitorEvent>,
    ctl: RunCtl,
) {
    let MonitorDeps {
        prober,
        link,
        iface,
        store,
        mut net_changes,
        clock,
    } = deps;
    let (isp_tx, mut isp_rx) = mpsc::unbounded_channel::<IspMsg>();
    let mut sd = ctl.shutdown.clone();
    let tick_every = cfg.tick.max(Duration::from_millis(1));
    let mut m = Monitor {
        detector: Detector::new(cfg.thresholds),
        open_start: None,
        #[cfg(test)]
        stall: cfg.stall.clone(),
        cfg,
        probes: Probes { prober, link },
        iface,
        store,
        clock,
        events,
        ctl,
        ctx: None,
        last_info: None,
        generation: 0,
        no_network: false,
        mac_waits: 0,
        discovering: false,
        incident_trace_gen: None,
        isp_retry_at: None,
        isp_tx,
    };
    let mut interval = tokio::time::interval(tick_every);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = wait_shutdown(&mut sd) => break,
            Some(msg) = isp_rx.recv() => {
                let now = (m.clock)();
                m.on_isp_msg(msg, now);
            }
            Some(()) = net_changes.recv() => {
                let now = (m.clock)();
                m.refresh_network(now, false).await;
            }
            _ = interval.tick() => m.tick().await,
        }
    }
    m.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::super::supervisor::spawn_supervised;
    use super::super::test_support::*;
    use super::*;
    use crate::model::{LayerState, SampleKind};
    use crate::net::iface::{fallback_network_id, network_id};
    use crate::probe::fake::{FakeProber, ProbeKey};
    use crate::probe::ProbeResult;
    use std::sync::Mutex;
    use tokio::time::sleep;

    fn drain(rx: &mut mpsc::Receiver<MonitorEvent>) -> Vec<MonitorEvent> {
        let mut v = Vec::new();
        while let Ok(e) = rx.try_recv() {
            v.push(e);
        }
        v
    }

    fn kinds_at(c: &rusqlite::Connection, ts: i64) -> Vec<String> {
        let mut st = c
            .prepare("SELECT kind FROM samples WHERE ts_ms = ?1 ORDER BY kind")
            .unwrap();
        st.query_map([ts], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn writes_one_batch_per_tick_with_all_kinds() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(healthy_prober(), iface.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(12)).await; // ticks at 0, 5, 10
        let c = fx.db();
        let ts: Vec<i64> = c
            .prepare("SELECT DISTINCT ts_ms FROM samples ORDER BY ts_ms")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(ts, vec![BASE_MS, BASE_MS + 5_000, BASE_MS + 10_000]);
        let base = ["dns", "internet", "isp", "router", "wifi_rssi"];
        assert_eq!(kinds_at(&c, ts[0]), base);
        for t in &ts[1..] {
            let mut k: Vec<String> = base.iter().map(|s| s.to_string()).collect();
            k.push("throughput".into());
            k.sort();
            assert_eq!(kinds_at(&c, *t), k);
        }
        let (ok, value): (i64, f64) = c
            .query_row(
                "SELECT ok, value FROM samples WHERE kind='isp' AND ts_ms = ?1",
                [ts[0]],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((ok, value), (1, 5.0));
        let seen: i64 = c
            .query_row("SELECT COUNT(*) FROM monitor_state", [], |r| r.get(0))
            .unwrap();
        let nets: i64 = c
            .query_row("SELECT COUNT(*) FROM networks", [], |r| r.get(0))
            .unwrap();
        assert_eq!((seen, nets), (1, 1));
        handle.shutdown().await;
        let evs = drain(&mut ev_rx);
        let ticks = evs
            .iter()
            .filter(|e| matches!(e, MonitorEvent::Tick(_)))
            .count();
        assert_eq!(ticks, 3);
        assert!(evs
            .iter()
            .any(|e| matches!(e, MonitorEvent::NetworkChanged { vpn: false, .. })));
    }

    #[tokio::test(start_paused = true)]
    async fn router_falls_back_to_tcp_when_icmp_never_answers() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                // ICMP would answer from tick 4 on: if the mode did not switch
                // after the third timeout, tick 4 would record 2 ms, not 3 ms.
                let p = healthy_prober()
                    .script(
                        ProbeKey::Icmp(ip("192.168.0.1"), 64),
                        vec![
                            ProbeResult::Timeout,
                            ProbeResult::Timeout,
                            ProbeResult::Timeout,
                            reply(2.0, "192.168.0.1"),
                        ],
                    )
                    .script(
                        ProbeKey::Tcp("192.168.0.1:80".parse().unwrap()),
                        vec![reply(3.0, "192.168.0.1")],
                    );
                fx2.deps(p, iface.clone())
            },
            ev_tx,
        );
        sleep(Duration::from_secs(27)).await; // ticks 0,5,10,15,20,25
        let c = fx.db();
        let rows: Vec<(i64, Option<f64>, i64)> = c
            .prepare("SELECT ts_ms, value, ok FROM samples WHERE kind='router' ORDER BY ts_ms")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(rows.len(), 6);
        // No lost router samples, even on the first ticks: the internet
        // answered, so the router was checked over TCP on the same tick.
        for r in &rows {
            assert_eq!((r.1, r.2), (Some(3.0), 1), "row {r:?}");
        }
        let incidents: i64 = c
            .query_row("SELECT COUNT(*) FROM incidents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(incidents, 0);
        handle.shutdown().await;
        for e in drain(&mut ev_rx) {
            assert!(
                !matches!(
                    e,
                    MonitorEvent::Detector(DetectorEvent::IncidentOpened { .. })
                ),
                "no incident for a router that only ignores ICMP"
            );
            if let MonitorEvent::Tick(t) = e {
                assert_eq!(t.states[&SampleKind::Router], LayerState::Ok);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn silent_router_is_missing_not_lost_while_the_internet_answers() {
        // Neither ICMP nor TCP reaches the router, but the internet answers:
        // the router is evidently forwarding, so its sample is Missing.
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                let p = healthy_prober().script(
                    ProbeKey::Icmp(ip("192.168.0.1"), 64),
                    vec![ProbeResult::Timeout],
                );
                fx2.deps(p, iface.clone())
            },
            ev_tx,
        );
        sleep(Duration::from_secs(27)).await;
        let c = fx.db();
        let routers: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM samples WHERE kind='router'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let internet: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM samples WHERE kind='internet' AND ok=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!((routers, internet), (0, 6));
        handle.shutdown().await;
        assert!(!drain(&mut ev_rx).iter().any(|e| matches!(
            e,
            MonitorEvent::Detector(DetectorEvent::IncidentOpened { .. })
        )));
    }

    #[tokio::test(start_paused = true)]
    async fn internet_falls_back_to_tcp_443_when_anchors_ignore_icmp() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                // ICMP to the anchors would answer from tick 4 on (10 ms); a
                // switched mode keeps reading TCP (15 ms).
                let silent_then = |rtt: f64, from: &str| {
                    vec![
                        ProbeResult::Timeout,
                        ProbeResult::Timeout,
                        ProbeResult::Timeout,
                        reply(rtt, from),
                    ]
                };
                let p = healthy_prober()
                    .script(
                        ProbeKey::Icmp(ip("1.1.1.1"), 64),
                        silent_then(10.0, "1.1.1.1"),
                    )
                    .script(
                        ProbeKey::Icmp(ip("8.8.8.8"), 64),
                        silent_then(10.0, "8.8.8.8"),
                    )
                    .script(
                        ProbeKey::Tcp("1.1.1.1:443".parse().unwrap()),
                        vec![reply(15.0, "1.1.1.1")],
                    )
                    .script(
                        ProbeKey::Tcp("8.8.8.8:443".parse().unwrap()),
                        vec![reply(17.0, "8.8.8.8")],
                    );
                fx2.deps(p, iface.clone())
            },
            ev_tx,
        );
        sleep(Duration::from_secs(27)).await;
        let c = fx.db();
        let rows: Vec<(Option<f64>, i64)> = c
            .prepare("SELECT value, ok FROM samples WHERE kind='internet' ORDER BY ts_ms")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(rows, vec![(Some(15.0), 1); 6]);
        handle.shutdown().await;
        for e in drain(&mut ev_rx) {
            assert!(!matches!(
                e,
                MonitorEvent::Detector(DetectorEvent::IncidentOpened { .. })
            ));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn incident_ends_at_the_last_tick_when_the_next_network_comes_after_a_gap() {
        // Incident open on A, then no network for a minute (the detector is
        // frozen), then network B: the incident ends at A's last tick.
        let fx = Fixture::new();
        let a = home_iface();
        let mut b = home_iface();
        b.gateway_mac = Some([9, 9, 9, 9, 9, 9]);
        let mut none = home_iface();
        none.gateway = None;
        none.gateway_mac = None;
        let id_a = network_id(a.gateway_mac.unwrap(), &a.adapter);
        let iface = FakeIface::new(a);
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let (nc_tx, nc_rx) = mpsc::channel(1);
        let nc_rx = Mutex::new(Some(nc_rx));
        let (fx2, iface2) = (fx.clone(), iface.clone());
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                let rx = nc_rx.lock().unwrap().take().unwrap();
                fx2.deps_with(dns_down_prober(), iface2.clone(), ok_link(), rx)
            },
            ev_tx,
        );
        sleep(Duration::from_secs(12)).await; // ticks 0, 5, 10: incident open
        iface.set(none);
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(60)).await;
        iface.set(b);
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(1)).await;
        let (end, notes): (i64, String) = fx
            .db()
            .query_row(
                "SELECT end_ms, notes FROM incidents WHERE network_id=?1",
                [&id_a],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((end, notes.as_str()), (BASE_MS + 10_000, "network changed"));
        handle.shutdown().await;
    }

    fn traces(c: &rusqlite::Connection) -> Vec<RouteTrace> {
        c.prepare("SELECT ts_ms, hops_json FROM traces ORDER BY ts_ms")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))
            .unwrap()
            .map(|r| {
                let (ts_ms, json) = r.unwrap();
                RouteTrace {
                    ts_ms,
                    hops: serde_json::from_str(&json).unwrap(),
                }
            })
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn discovery_stores_a_trace() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(healthy_prober(), iface.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(2)).await;
        let t = traces(&fx.db());
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].hops[0].addr.as_deref(), Some("203.0.113.9"));
        assert!(!t[0].is_detailed());
        handle.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn incident_open_records_one_detailed_trace() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(dns_down_prober(), iface.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(22)).await; // incident open since tick 2, still open
        let t = traces(&fx.db());
        let detailed = t.iter().filter(|t| t.is_detailed()).count();
        assert_eq!(detailed, 1, "exactly one detailed trace");
        assert_eq!(t.len(), 2, "plus the discovery trace");
        handle.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn fallback_id_network_gets_no_incident_trace() {
        let fx = Fixture::new();
        let mut no_mac = home_iface();
        no_mac.gateway_mac = None;
        let iface = FakeIface::new(no_mac);
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(dns_down_prober(), iface.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(32)).await;
        let c = fx.db();
        let incidents: i64 = c
            .query_row("SELECT COUNT(*) FROM incidents", [], |r| r.get(0))
            .unwrap();
        assert!(incidents >= 1);
        let t = traces(&c);
        assert!(t.iter().all(|t| !t.is_detailed()));
        handle.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn open_incident_records_vpn() {
        let fx = Fixture::new();
        let mut vpn = home_iface();
        vpn.is_vpn = true;
        let iface = FakeIface::new(vpn);
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(dns_down_prober(), iface.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(12)).await;
        let v: i64 = fx
            .db()
            .query_row("SELECT vpn FROM incidents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 1);
        handle.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn network_change_closes_incident_and_resets() {
        let fx = Fixture::new();
        let a = home_iface();
        let mut b = home_iface();
        b.gateway_mac = Some([9, 9, 9, 9, 9, 9]);
        let id_a = network_id(a.gateway_mac.unwrap(), &a.adapter);
        let id_b = network_id(b.gateway_mac.unwrap(), &b.adapter);
        let iface = FakeIface::new(a);
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (nc_tx, nc_rx) = mpsc::channel(1);
        let nc_rx = Mutex::new(Some(nc_rx));
        let (fx2, iface2) = (fx.clone(), iface.clone());
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                let p = dns_down_prober()
                    .script(
                        ProbeKey::Icmp(ip("1.1.1.1"), 1),
                        vec![
                            ProbeResult::TtlExpired {
                                rtt_ms: 5.0,
                                from: ip("203.0.113.9"),
                            },
                            ProbeResult::TtlExpired {
                                rtt_ms: 5.0,
                                from: ip("203.0.113.77"),
                            },
                        ],
                    )
                    .script(
                        ProbeKey::Icmp(ip("203.0.113.77"), 64),
                        vec![reply(7.0, "203.0.113.77")],
                    );
                let rx = nc_rx.lock().unwrap().take().unwrap();
                fx2.deps_with(p, iface2.clone(), ok_link(), rx)
            },
            ev_tx,
        );
        sleep(Duration::from_secs(12)).await; // DNS Down by the third tick
        let open: i64 = fx
            .db()
            .query_row(
                "SELECT COUNT(*) FROM incidents WHERE network_id=?1 AND end_ms IS NULL",
                [&id_a],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(open, 1);

        iface.set(b);
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(1)).await; // handled at once, before the next tick
        let (end, notes): (i64, String) = fx
            .db()
            .query_row(
                "SELECT end_ms, notes FROM incidents WHERE network_id=?1",
                [&id_a],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((end, notes.as_str()), (BASE_MS + 12_000, "network changed"));

        sleep(Duration::from_secs(5)).await; // tick at 15 on the new network
        let c = fx.db();
        let (isp,): (f64,) = c
            .query_row(
                "SELECT value FROM samples WHERE network_id=?1 AND kind='isp'",
                [&id_b],
                |r| Ok((r.get(0)?,)),
            )
            .unwrap();
        assert_eq!(isp, 7.0, "ISP hop rediscovered for the new network");
        handle.shutdown().await;
        let evs = drain(&mut ev_rx);
        assert!(evs.iter().any(|e| matches!(
            e,
            MonitorEvent::Detector(DetectorEvent::IncidentClosed {
                reason: CloseReason::NetworkChanged,
                ..
            })
        )));
        let changes: Vec<_> = evs
            .iter()
            .filter_map(|e| match e {
                MonitorEvent::NetworkChanged { network_id, .. } => network_id.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(changes, vec![id_a, id_b]);
    }

    #[tokio::test(start_paused = true)]
    async fn record_mode_dumps_a_closed_incident_for_replay() {
        let fx = Fixture::new();
        let a = home_iface();
        let mut b = home_iface();
        b.gateway_mac = Some([9, 9, 9, 9, 9, 9]);
        let iface = FakeIface::new(a);
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let (nc_tx, nc_rx) = mpsc::channel(1);
        let nc_rx = Mutex::new(Some(nc_rx));
        let rec = tempfile::tempdir().unwrap();
        let cfg = MonitorConfig {
            record_dir: Some(rec.path().join("fixtures")),
            ..test_cfg()
        };
        let (fx2, iface2) = (fx.clone(), iface.clone());
        let handle = spawn_supervised(
            cfg,
            move || {
                let p = dns_down_prober();
                let rx = nc_rx.lock().unwrap().take().unwrap();
                fx2.deps_with(p, iface2.clone(), ok_link(), rx)
            },
            ev_tx,
        );
        sleep(Duration::from_secs(12)).await; // DNS Down: incident open
        iface.set(b);
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(1)).await; // closes it (network changed)
        fx.store.flush();
        let files: Vec<_> = std::fs::read_dir(rec.path().join("fixtures"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "one incident, one fixture");
        let ticks = record::load_fixture(&files[0]).unwrap();
        assert!(ticks.len() >= 3);
        assert!(ticks.iter().any(|t| t.dns == crate::model::Obs::Timeout));
        handle.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn no_gateway_waits_without_restarting() {
        let fx = Fixture::new();
        let mut no_gw = home_iface();
        no_gw.gateway = None;
        no_gw.gateway_mac = None;
        let iface = FakeIface::new(no_gw);
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (nc_tx, nc_rx) = mpsc::channel(1);
        let nc_rx = Mutex::new(Some(nc_rx));
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (fx2, iface2, calls2) = (fx.clone(), iface.clone(), Arc::clone(&calls));
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                calls2.fetch_add(1, Ordering::SeqCst);
                let rx = nc_rx.lock().unwrap().take().unwrap();
                fx2.deps_with(healthy_prober(), iface2.clone(), ok_link(), rx)
            },
            ev_tx,
        );
        let health = handle.health();
        sleep(Duration::from_secs(12)).await;
        let samples: i64 = fx
            .db()
            .query_row("SELECT COUNT(*) FROM samples", [], |r| r.get(0))
            .unwrap();
        assert_eq!(samples, 0);
        assert_eq!(*health.borrow(), MonitorHealth::Running);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "no restarts");
        assert_eq!(handle.last_heartbeat_ms(), BASE_MS + 10_000);
        let evs = drain(&mut ev_rx);
        let no_net = evs
            .iter()
            .filter(|e| matches!(e, MonitorEvent::NoNetwork))
            .count();
        assert_eq!(no_net, 1, "once per episode");

        iface.set(home_iface());
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(6)).await;
        let samples: i64 = fx
            .db()
            .query_row("SELECT COUNT(*) FROM samples", [], |r| r.get(0))
            .unwrap();
        assert!(samples > 0, "ticks resumed");
        assert!(drain(&mut ev_rx)
            .iter()
            .any(|e| matches!(e, MonitorEvent::NetworkChanged { .. })));
        handle.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_closes_open_incident_and_flushes() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(dns_down_prober(), iface.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(12)).await;
        handle.shutdown().await;
        let notes: Option<String> = fx
            .db()
            .query_row("SELECT notes FROM incidents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(notes.as_deref(), Some("monitor stopped"));
    }

    /// Real time, real `spawn_blocking`: the production execution path.
    #[tokio::test]
    async fn blocking_exec_probes_and_discovers_isp_in_background() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let cfg = MonitorConfig {
            tick: Duration::from_millis(40),
            probe_timeout: Duration::from_millis(200),
            ..MonitorConfig::default()
        };
        let handle = spawn_supervised(
            cfg,
            move || fx2.deps(healthy_prober(), iface.clone()),
            ev_tx,
        );
        let count = |kind: &str| -> i64 {
            fx.db()
                .query_row("SELECT COUNT(*) FROM samples WHERE kind=?1", [kind], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        // Real time under load: poll instead of sleeping a fixed time.
        for _ in 0..100 {
            if count("router") >= 3 && count("isp") >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        handle.shutdown().await;
        assert!(count("router") >= 3);
        assert!(count("isp") >= 1, "hop found in the background");
    }

    fn crashy_prober() -> FakeProber {
        // 15 discovery calls (the walk runs to TTL 15 on a silent path) + 5 probes
        // per tick + 45 for the incident trace (TTL 1 plus 4 silent TTLs x 3 probes = 15): call
        // 41 is the first of tick 3 (t = 10 s), after DNS went Slow on tick 2
        // and opened the incident.
        dns_down_prober().panic_on_call(41)
    }

    fn incident_rows(c: &rusqlite::Connection) -> Vec<(Option<i64>, Option<String>)> {
        c.prepare("SELECT end_ms, notes FROM incidents")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn crash_mid_incident_closes_incident() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let (fx2, runs) = (fx.clone(), Arc::new(std::sync::atomic::AtomicU32::new(0)));
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                let p = if runs.fetch_add(1, Ordering::SeqCst) == 0 {
                    crashy_prober()
                } else {
                    healthy_prober()
                };
                fx2.deps(p, iface.clone())
            },
            ev_tx,
        );
        sleep(Duration::from_secs(20)).await; // incident open, crash at 10 (call 41), restart at 11
        let rows = incident_rows(&fx.db());
        assert_eq!(
            rows,
            vec![(Some(BASE_MS + 10_000), Some("monitor stopped".to_string()))]
        );
        handle.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_during_backoff_flushes() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let (fx2, runs) = (fx.clone(), Arc::new(std::sync::atomic::AtomicU32::new(0)));
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                let p = if runs.fetch_add(1, Ordering::SeqCst) == 0 {
                    crashy_prober()
                } else {
                    healthy_prober()
                };
                fx2.deps(p, iface.clone())
            },
            ev_tx,
        );
        sleep(Duration::from_millis(10_500)).await; // crashed at 10, backoff until 11
        handle.shutdown().await;
        // No flush here: shutdown itself must have made the Close durable.
        let c = rusqlite::Connection::open(&fx.path).unwrap();
        assert_eq!(
            incident_rows(&c),
            vec![(Some(BASE_MS + 10_000), Some("monitor stopped".to_string()))]
        );
    }

    struct SlowIface {
        inner: FakeIface,
        calls: std::sync::atomic::AtomicU32,
    }

    impl IfaceSource for SlowIface {
        fn current(&self) -> Result<IfaceInfo, crate::net::iface::IfaceError> {
            if self.calls.fetch_add(1, Ordering::SeqCst) >= 1 {
                std::thread::sleep(Duration::from_millis(700));
            }
            self.inner.current()
        }
    }

    struct SlowLink(
        crate::net::link::FakeLinkReader,
        std::sync::atomic::AtomicU32,
    );

    impl crate::net::link::LinkReader for SlowLink {
        fn wifi(&self) -> Result<crate::net::link::WifiLink, crate::net::link::WifiUnavailable> {
            if self.1.fetch_add(1, Ordering::SeqCst) >= 1 {
                std::thread::sleep(Duration::from_millis(700));
            }
            self.0.wifi()
        }
        fn bytes_total(&self) -> Option<u64> {
            self.0.bytes_total()
        }
    }

    fn slow_cfg() -> MonitorConfig {
        // Outer limit = 50 ms + 500 ms slack, shorter than the 700 ms hang.
        MonitorConfig {
            tick: Duration::from_millis(40),
            probe_timeout: Duration::from_millis(50),
            ..MonitorConfig::default()
        }
    }

    #[tokio::test]
    async fn hung_iface_read_keeps_the_current_network_and_keeps_probing() {
        // Every interface read after the first hangs past the outer limit.
        // A timed-out read is not "no network": the known network stays and
        // its probes keep running.
        let fx = Fixture::new();
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            slow_cfg(),
            move || {
                let mut d = fx2.deps(healthy_prober(), FakeIface::new(home_iface()));
                d.iface = Arc::new(SlowIface {
                    inner: FakeIface::new(home_iface()),
                    calls: Default::default(),
                });
                d
            },
            ev_tx,
        );
        let count = || -> i64 {
            fx.db()
                .query_row(
                    "SELECT COUNT(*) FROM samples WHERE kind='router'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        sleep(Duration::from_millis(300)).await;
        let hb1 = handle.last_heartbeat_ms();
        // Real time under load: poll with a bounded wait.
        for _ in 0..100 {
            if handle.last_heartbeat_ms() > hb1 && count() >= 3 {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert!(handle.last_heartbeat_ms() > hb1, "heartbeat advanced");
        handle.shutdown().await;
        assert!(count() >= 3, "router samples keep flowing: {}", count());
        let evs = drain(&mut ev_rx);
        assert!(!evs.iter().any(|e| matches!(e, MonitorEvent::NoNetwork)));
        let changes = evs
            .iter()
            .filter(|e| matches!(e, MonitorEvent::NetworkChanged { .. }))
            .count();
        assert_eq!(changes, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn unreadable_gateway_mac_mid_outage_keeps_the_same_network() {
        let fx = Fixture::new();
        let a = home_iface();
        let id_a = network_id(a.gateway_mac.unwrap(), &a.adapter);
        let mut no_mac = home_iface();
        no_mac.gateway_mac = None;
        let iface = FakeIface::new(a);
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (nc_tx, nc_rx) = mpsc::channel(1);
        let nc_rx = Mutex::new(Some(nc_rx));
        let (fx2, iface2) = (fx.clone(), iface.clone());
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                let rx = nc_rx.lock().unwrap().take().unwrap();
                fx2.deps_with(dns_down_prober(), iface2.clone(), ok_link(), rx)
            },
            ev_tx,
        );
        sleep(Duration::from_secs(12)).await; // incident open on A
        iface.set(no_mac);
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(10)).await; // ticks at 15 and 20 without a MAC
        let c = fx.db();
        let open: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM incidents WHERE network_id=?1 AND end_ms IS NULL",
                [&id_a],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(open, 1, "the incident stays open on the same network");
        let ids: Vec<String> = c
            .prepare("SELECT DISTINCT network_id FROM samples")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(ids, vec![id_a.clone()]);
        let last: i64 = c
            .query_row("SELECT MAX(ts_ms) FROM samples", [], |r| r.get(0))
            .unwrap();
        assert_eq!(last, BASE_MS + 20_000, "probing went on");
        handle.shutdown().await;
        let changes = drain(&mut ev_rx)
            .iter()
            .filter(|e| matches!(e, MonitorEvent::NetworkChanged { .. }))
            .count();
        assert_eq!(changes, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn new_network_waits_for_the_gateway_mac_before_it_gets_an_id() {
        let fx = Fixture::new();
        let mut no_mac = home_iface();
        no_mac.gateway_mac = None;
        let iface = FakeIface::new(no_mac);
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (fx2, iface2) = (fx.clone(), iface.clone());
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(healthy_prober(), iface2.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(7)).await; // ticks 0 and 5 without a MAC
        let c = fx.db();
        let (samples, nets): (i64, i64) = c
            .query_row(
                "SELECT (SELECT COUNT(*) FROM samples), (SELECT COUNT(*) FROM networks)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((samples, nets), (0, 0), "nothing under a made-up id");
        let waiting = drain(&mut ev_rx);
        assert!(!waiting
            .iter()
            .any(|e| matches!(e, MonitorEvent::NetworkChanged { .. })));
        let no_net = waiting
            .iter()
            .filter(|e| matches!(e, MonitorEvent::NoNetwork))
            .count();
        assert_eq!(no_net, 1, "said once while waiting, not every tick");

        let a = home_iface();
        let id_a = network_id(a.gateway_mac.unwrap(), &a.adapter);
        iface.set(a);
        sleep(Duration::from_secs(5)).await; // tick at 10 reads the MAC
        let ids: Vec<String> = fx
            .db()
            .prepare("SELECT network_id FROM networks")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(ids, vec![id_a.clone()]);
        handle.shutdown().await;
        assert!(drain(&mut ev_rx).iter().any(|e| matches!(
            e,
            MonitorEvent::NetworkChanged { network_id: Some(id), .. } if *id == id_a
        )));
    }

    fn sample_ids(c: &rusqlite::Connection) -> Vec<String> {
        c.prepare("SELECT DISTINCT network_id FROM samples")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    fn first_sample_ts(c: &rusqlite::Connection) -> i64 {
        c.query_row("SELECT MIN(ts_ms) FROM samples", [], |r| r.get(0))
            .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_gateway_mac_that_never_reads_gets_a_fallback_identity_after_three_ticks() {
        let fx = Fixture::new();
        let mut no_mac = home_iface();
        no_mac.gateway_mac = None;
        let id = fallback_network_id(no_mac.gateway.unwrap(), &no_mac.adapter);
        let iface = FakeIface::new(no_mac);
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (fx2, iface2) = (fx.clone(), iface.clone());
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(healthy_prober(), iface2.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(7)).await; // ticks 0 and 5: still waiting
        assert!(
            sample_ids(&fx.db()).is_empty(),
            "nothing under a made-up id"
        );
        sleep(Duration::from_secs(5)).await; // tick 10 is the third
        let c = fx.db();
        assert_eq!(sample_ids(&c), vec![id.clone()]);
        assert_eq!(first_sample_ts(&c), BASE_MS + 10_000);

        // The MAC turning readable later does not flap the identity.
        iface.set(home_iface());
        sleep(Duration::from_secs(10)).await;
        assert_eq!(sample_ids(&fx.db()), vec![id.clone()]);
        handle.shutdown().await;
        let evs = drain(&mut ev_rx);
        let no_net = evs
            .iter()
            .filter(|e| matches!(e, MonitorEvent::NoNetwork))
            .count();
        assert_eq!(no_net, 1, "said once while waiting");
        let changes: Vec<_> = evs
            .iter()
            .filter_map(|e| match e {
                MonitorEvent::NetworkChanged {
                    network_id,
                    identity_fallback,
                    ..
                } => Some((network_id.clone(), *identity_fallback)),
                _ => None,
            })
            .collect();
        assert_eq!(changes, vec![(Some(id), true)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_mac_that_reads_on_the_second_tick_uses_the_mac_identity() {
        let fx = Fixture::new();
        let mut no_mac = home_iface();
        no_mac.gateway_mac = None;
        let iface = FakeIface::new(no_mac);
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (fx2, iface2) = (fx.clone(), iface.clone());
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(healthy_prober(), iface2.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(2)).await; // tick 0 without a MAC
        let a = home_iface();
        let id_a = network_id(a.gateway_mac.unwrap(), &a.adapter);
        iface.set(a);
        sleep(Duration::from_secs(14)).await; // ticks 5, 10, 15
        assert_eq!(sample_ids(&fx.db()), vec![id_a.clone()]);
        handle.shutdown().await;
        assert!(drain(&mut ev_rx).iter().any(|e| matches!(
            e,
            MonitorEvent::NetworkChanged { network_id: Some(id), identity_fallback: false, .. }
                if *id == id_a
        )));
    }

    #[tokio::test(start_paused = true)]
    async fn a_fallback_network_is_re_evaluated_after_a_no_network_spell() {
        let fx = Fixture::new();
        let mut no_mac = home_iface();
        no_mac.gateway_mac = None;
        let fallback = fallback_network_id(no_mac.gateway.unwrap(), &no_mac.adapter);
        let mut none = home_iface();
        none.gateway = None;
        none.gateway_mac = None;
        let a = home_iface();
        let id_a = network_id(a.gateway_mac.unwrap(), &a.adapter);
        let iface = FakeIface::new(no_mac);
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (nc_tx, nc_rx) = mpsc::channel(1);
        let nc_rx = Mutex::new(Some(nc_rx));
        let (fx2, iface2) = (fx.clone(), iface.clone());
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                let rx = nc_rx.lock().unwrap().take().unwrap();
                fx2.deps_with(healthy_prober(), iface2.clone(), ok_link(), rx)
            },
            ev_tx,
        );
        sleep(Duration::from_secs(12)).await; // fallback from tick 10
        iface.set(none);
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(1)).await;
        iface.set(a);
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(5)).await;
        handle.shutdown().await;
        let mut ids = sample_ids(&fx.db());
        ids.sort();
        let mut want = vec![fallback, id_a];
        want.sort();
        assert_eq!(ids, want);
        let flags: Vec<bool> = drain(&mut ev_rx)
            .into_iter()
            .filter_map(|e| match e {
                MonitorEvent::NetworkChanged {
                    identity_fallback, ..
                } => Some(identity_fallback),
                _ => None,
            })
            .collect();
        assert_eq!(flags, vec![true, false]);
    }

    #[tokio::test(start_paused = true)]
    async fn reconnecting_to_the_same_network_announces_it_again() {
        let fx = Fixture::new();
        let a = home_iface();
        let id_a = network_id(a.gateway_mac.unwrap(), &a.adapter);
        let mut none = home_iface();
        none.gateway = None;
        none.gateway_mac = None;
        let iface = FakeIface::new(a.clone());
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (nc_tx, nc_rx) = mpsc::channel(1);
        let nc_rx = Mutex::new(Some(nc_rx));
        let (fx2, iface2) = (fx.clone(), iface.clone());
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                let rx = nc_rx.lock().unwrap().take().unwrap();
                fx2.deps_with(healthy_prober(), iface2.clone(), ok_link(), rx)
            },
            ev_tx,
        );
        sleep(Duration::from_secs(2)).await;
        iface.set(none);
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(5)).await;
        iface.set(a);
        nc_tx.send(()).await.unwrap();
        sleep(Duration::from_secs(1)).await;
        handle.shutdown().await;
        let seq: Vec<Option<String>> = drain(&mut ev_rx)
            .into_iter()
            .filter_map(|e| match e {
                MonitorEvent::NetworkChanged { network_id, .. } => Some(network_id),
                MonitorEvent::NoNetwork => Some(None),
                _ => None,
            })
            .collect();
        assert_eq!(seq, vec![Some(id_a.clone()), None, Some(id_a)]);
    }

    #[tokio::test(start_paused = true)]
    async fn wired_network_records_no_wifi_signal() {
        // Docked on Ethernet with Wi-Fi still associated: the Wi-Fi reading
        // belongs to another adapter, so none is recorded.
        let fx = Fixture::new();
        let mut wired = home_iface();
        wired.adapter = "Ethernet".into();
        wired.is_wifi = false;
        let iface = FakeIface::new(wired);
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            test_cfg(),
            move || fx2.deps(healthy_prober(), iface.clone()),
            ev_tx,
        );
        sleep(Duration::from_secs(12)).await;
        let c = fx.db();
        let (wifi, routers): (i64, i64) = c
            .query_row(
                "SELECT (SELECT COUNT(*) FROM samples WHERE kind='wifi_rssi'), \
                 (SELECT COUNT(*) FROM samples WHERE kind='router')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((wifi, routers), (0, 3));
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn hung_link_read_gives_none_and_ticks_continue() {
        let fx = Fixture::new();
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            slow_cfg(),
            move || {
                let mut d = fx2.deps(healthy_prober(), FakeIface::new(home_iface()));
                d.link = Arc::new(SlowLink(
                    crate::net::link::FakeLinkReader::new(),
                    Default::default(),
                ));
                d
            },
            ev_tx,
        );
        let routers = || -> i64 {
            fx.db()
                .query_row(
                    "SELECT COUNT(*) FROM samples WHERE kind='router'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        sleep(Duration::from_millis(300)).await;
        let hb1 = handle.last_heartbeat_ms();
        // Real time under load: poll with a bounded wait, not a fixed sleep.
        for _ in 0..100 {
            if handle.last_heartbeat_ms() > hb1 && routers() >= 3 {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert!(handle.last_heartbeat_ms() > hb1, "heartbeat advanced");
        handle.shutdown().await;
        let n = routers();
        assert!(n >= 3, "router samples keep flowing: {n}");
    }

    #[tokio::test(start_paused = true)]
    async fn ssid_is_latched_per_network_episode() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let link = ssid_link("HomeNet");
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (fx2, link2) = (fx.clone(), Arc::clone(&link));
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                fx2.deps_with(
                    healthy_prober(),
                    iface.clone(),
                    Arc::clone(&link2),
                    mpsc::channel(1).1,
                )
            },
            ev_tx,
        );
        sleep(Duration::from_secs(2)).await;
        let mac = home_iface().gateway_mac.unwrap();
        let expected = network_id(mac, "HomeNet");
        let first = drain(&mut ev_rx);
        assert!(first.iter().any(|e| matches!(
            e,
            MonitorEvent::NetworkChanged { network_id: Some(id), label, .. }
                if *id == expected && label == "HomeNet"
        )));
        // A later transient wifi() failure must not change the id.
        *link.wifi.lock().unwrap() = Err(crate::net::link::WifiUnavailable::LocationOff);
        sleep(Duration::from_secs(12)).await;
        let later = drain(&mut ev_rx);
        assert!(!later
            .iter()
            .any(|e| matches!(e, MonitorEvent::NetworkChanged { .. })));
        handle.shutdown().await;
    }
}
