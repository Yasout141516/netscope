//! Pure incident detector: probe observations in, layer states and incidents out.
use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::model::{LayerState, Obs, SampleKind};

/// Ticks judged together when classifying a layer; an incident opens inside it.
pub(crate) const RING: usize = 12;
const GAP_MS: i64 = 30_000;
/// Clean ticks in a row that close an incident.
pub(crate) const RECOVERY_STREAK: u32 = 24;
const CALM_RUN_FOR_SLOW: u32 = 12;
const WIFI_SLOW_BELOW: f64 = crate::wifi::WEAK_BELOW_DBM as f64;
const WIFI_OK_FROM: f64 = -70.0;

/// Latency kinds in event order. The index doubles as the index into `Detector::tracks`.
const LATENCY: [SampleKind; 4] = [
    SampleKind::Router,
    SampleKind::Isp,
    SampleKind::Internet,
    SampleKind::Dns,
];
const ALL_KINDS: [SampleKind; 5] = [
    SampleKind::Router,
    SampleKind::Isp,
    SampleKind::Internet,
    SampleKind::Dns,
    SampleKind::WifiRssi,
];
/// Worst-kind candidates in tie-break order: Router, Dns, Internet. The ISP
/// hop is never named worst; hop-only evidence is usually ICMP
/// deprioritisation (eng review §5.3).
const WORST_ORDER: [usize; 3] = [0, 3, 2];
/// Kinds that can open or hold open an incident: Router, Internet, Dns.
const INCIDENT_KINDS: [usize; 3] = [0, 2, 3];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Thresholds {
    pub router_ms: f64,
    pub dns_ms: f64,
    pub isp_ms: f64,
    pub internet_ms: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            router_ms: 30.0,
            dns_ms: 150.0,
            isp_ms: 80.0,
            internet_ms: 150.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tick {
    pub ts_ms: i64,
    pub router: Obs,
    pub isp: Obs,
    pub internet: Obs,
    pub dns: Obs,
    pub wifi_rssi: Option<i32>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloseReason {
    Recovered,
    Asleep,
    NetworkChanged,
    Shutdown,
}

impl CloseReason {
    pub fn note(&self) -> Option<&'static str> {
        match self {
            CloseReason::Recovered => None,
            CloseReason::Asleep => Some("asleep"),
            CloseReason::NetworkChanged => Some("network changed"),
            CloseReason::Shutdown => Some("monitor stopped"),
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DetectorEvent {
    StateChanged {
        kind: SampleKind,
        from: LayerState,
        to: LayerState,
        ts_ms: i64,
    },
    IncidentOpened {
        start_ms: i64,
        worst: SampleKind,
    },
    IncidentUpdated {
        worst: SampleKind,
        peak_loss_pct: f64,
        peak_rtt_ms: f64,
    },
    IncidentClosed {
        end_ms: i64,
        reason: CloseReason,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Clean,
    Slow,
    Down,
}

struct Track {
    ring: VecDeque<Obs>,
    /// Consecutive ticks whose own Obs was clean (Rtt <= threshold).
    streak: u32,
    state: LayerState,
    /// Consecutive classifications that were Slow-or-better.
    calm_run: u32,
    calm_has_slow: bool,
}

impl Track {
    fn new() -> Self {
        Self {
            ring: VecDeque::with_capacity(RING + 1),
            streak: 0,
            state: LayerState::Ok,
            calm_run: 0,
            calm_has_slow: false,
        }
    }

    fn clear(&mut self) {
        *self = Self::new();
    }
}

struct Incident {
    worst: SampleKind,
    peak_loss_pct: f64,
    peak_rtt_ms: f64,
}

pub struct Detector {
    thresholds: Thresholds,
    tracks: [Track; 4],
    wifi: VecDeque<i32>,
    wifi_state: LayerState,
    last_ts: Option<i64>,
    incident: Option<Incident>,
}

/// (loss %, p95 when the window has 3 or more Rtt values).
fn window_stats(ring: &VecDeque<Obs>) -> (f64, Option<f64>) {
    let n = ring.len();
    if n == 0 {
        return (0.0, None);
    }
    let timeouts = ring.iter().filter(|o| matches!(o, Obs::Timeout)).count();
    let loss = timeouts as f64 / n as f64 * 100.0;
    let mut rtts: Vec<f64> = ring
        .iter()
        .filter_map(|o| match o {
            Obs::Rtt(v) => Some(*v),
            _ => None,
        })
        .collect();
    if rtts.len() < 3 {
        return (loss, None);
    }
    rtts.sort_by(|a, b| a.total_cmp(b));
    (loss, p95_sorted(&rtts))
}

/// p95 of an ascending slice by linear interpolation (numpy default, R-7).
pub(crate) fn p95_sorted(sorted: &[f64]) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let pos = 0.95 * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(sorted.len() - 1);
    let frac = pos - lo as f64;
    Some(sorted[lo] + (sorted[hi] - sorted[lo]) * frac)
}

fn classify(ring: &VecDeque<Obs>, threshold: f64) -> Class {
    if ring.is_empty() {
        return Class::Clean;
    }
    let (loss, p95) = window_stats(ring);
    let timeouts = ring.iter().filter(|o| matches!(o, Obs::Timeout)).count();
    let last3_down =
        ring.len() >= 3 && ring.iter().rev().take(3).all(|o| matches!(o, Obs::Timeout));
    let over = ring
        .iter()
        .filter(|o| matches!(o, Obs::Rtt(v) if *v > threshold))
        .count();
    if (timeouts >= 3 && loss > 20.0) || last3_down {
        Class::Down
    } else if (timeouts >= 2 && loss >= 3.0) || (p95.is_some_and(|p| p > threshold) && over >= 2) {
        Class::Slow
    } else {
        Class::Clean
    }
}

fn median(vals: &VecDeque<i32>) -> f64 {
    let mut v: Vec<i32> = vals.iter().copied().collect();
    v.sort_unstable();
    let n = v.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        f64::from(v[n / 2])
    } else {
        (f64::from(v[n / 2 - 1]) + f64::from(v[n / 2])) / 2.0
    }
}

fn severity(s: LayerState) -> u8 {
    match s {
        LayerState::Down => 2,
        LayerState::Slow => 1,
        _ => 0,
    }
}

impl Detector {
    pub fn new(thresholds: Thresholds) -> Self {
        Self {
            thresholds,
            tracks: [Track::new(), Track::new(), Track::new(), Track::new()],
            wifi: VecDeque::with_capacity(RING + 1),
            wifi_state: LayerState::Ok,
            last_ts: None,
            incident: None,
        }
    }

    pub fn states(&self) -> BTreeMap<SampleKind, LayerState> {
        let mut m = BTreeMap::new();
        for (i, k) in LATENCY.iter().enumerate() {
            m.insert(*k, self.tracks[i].state);
        }
        m.insert(SampleKind::WifiRssi, self.wifi_state);
        m
    }

    pub fn reset(&mut self) {
        for t in &mut self.tracks {
            t.clear();
        }
        self.wifi.clear();
        self.wifi_state = LayerState::Ok;
        self.last_ts = None;
        self.incident = None;
    }

    /// Closes the open incident, if any, at `ts_ms`. When `ts_ms` is past the
    /// gap limit after the last sample (or before it), the detector saw
    /// nothing in between, so the incident ends at that last sample instead.
    pub fn close_now(&mut self, ts_ms: i64, reason: CloseReason) -> Vec<DetectorEvent> {
        let end_ms = match self.last_ts {
            Some(last) if ts_ms.saturating_sub(last) > GAP_MS || ts_ms < last => last,
            _ => ts_ms,
        };
        match self.incident.take() {
            Some(_) => vec![DetectorEvent::IncidentClosed { end_ms, reason }],
            None => Vec::new(),
        }
    }

    pub fn observe(&mut self, t: &Tick) -> Vec<DetectorEvent> {
        let mut ev = Vec::new();
        if let Some(last) = self.last_ts {
            if t.ts_ms.saturating_sub(last) > GAP_MS || t.ts_ms < last {
                self.handle_gap(last, t.ts_ms, &mut ev);
            }
        }
        self.last_ts = Some(t.ts_ms);

        let obs = [t.router, t.isp, t.internet, t.dns];
        for (i, o) in obs.into_iter().enumerate() {
            self.step_latency(i, o, t.ts_ms, &mut ev);
        }
        if let Some(rssi) = t.wifi_rssi {
            self.step_wifi(rssi, t.ts_ms, &mut ev);
        }
        self.step_incident(t.ts_ms, &mut ev);
        ev
    }

    fn handle_gap(&mut self, last_ts: i64, now: i64, ev: &mut Vec<DetectorEvent>) {
        ev.extend(self.close_now(last_ts, CloseReason::Asleep));
        let current = self.states();
        for kind in ALL_KINDS {
            let from = current[&kind];
            if from != LayerState::Asleep {
                ev.push(DetectorEvent::StateChanged {
                    kind,
                    from,
                    to: LayerState::Asleep,
                    ts_ms: last_ts,
                });
            }
        }
        for t in &mut self.tracks {
            t.clear();
        }
        self.wifi.clear();
        self.wifi_state = LayerState::Ok;
        self.incident = None;
        for kind in ALL_KINDS {
            ev.push(DetectorEvent::StateChanged {
                kind,
                from: LayerState::Asleep,
                to: LayerState::Ok,
                ts_ms: now,
            });
        }
    }

    fn threshold(&self, i: usize) -> f64 {
        match LATENCY[i] {
            SampleKind::Router => self.thresholds.router_ms,
            SampleKind::Isp => self.thresholds.isp_ms,
            SampleKind::Internet => self.thresholds.internet_ms,
            _ => self.thresholds.dns_ms,
        }
    }

    fn step_latency(&mut self, i: usize, obs: Obs, ts_ms: i64, ev: &mut Vec<DetectorEvent>) {
        let thr = self.threshold(i);
        let obs = match obs {
            Obs::Rtt(v) if !v.is_finite() => Obs::Timeout,
            o => o,
        };
        let tr = &mut self.tracks[i];
        match obs {
            Obs::Missing => return,
            Obs::Timeout => tr.streak = 0,
            Obs::Rtt(v) => {
                tr.streak = if v <= thr {
                    tr.streak.saturating_add(1)
                } else {
                    0
                }
            }
        }
        tr.ring.push_back(obs);
        while tr.ring.len() > RING {
            tr.ring.pop_front();
        }

        let class = classify(&tr.ring, thr);
        match class {
            Class::Down => {
                tr.calm_run = 0;
                tr.calm_has_slow = false;
            }
            Class::Slow => {
                tr.calm_run = tr.calm_run.saturating_add(1);
                tr.calm_has_slow = true;
            }
            Class::Clean => tr.calm_run = tr.calm_run.saturating_add(1),
        }
        let recovered = class == Class::Clean && tr.streak >= RECOVERY_STREAK;
        let new_state = match (tr.state, class) {
            (LayerState::Slow, Class::Down) => LayerState::Down,
            (LayerState::Slow, _) => {
                if recovered {
                    LayerState::Ok
                } else {
                    LayerState::Slow
                }
            }
            (LayerState::Down, _) => {
                if recovered {
                    LayerState::Ok
                } else if tr.calm_run >= CALM_RUN_FOR_SLOW && tr.calm_has_slow {
                    LayerState::Slow
                } else {
                    LayerState::Down
                }
            }
            (_, Class::Clean) => LayerState::Ok,
            (_, Class::Slow) => LayerState::Slow,
            (_, Class::Down) => LayerState::Down,
        };
        if new_state != tr.state {
            ev.push(DetectorEvent::StateChanged {
                kind: LATENCY[i],
                from: tr.state,
                to: new_state,
                ts_ms,
            });
            tr.state = new_state;
        }
    }

    fn step_wifi(&mut self, rssi: i32, ts_ms: i64, ev: &mut Vec<DetectorEvent>) {
        self.wifi.push_back(rssi);
        while self.wifi.len() > RING {
            self.wifi.pop_front();
        }
        let m = median(&self.wifi);
        let new_state = if m < WIFI_SLOW_BELOW {
            LayerState::Slow
        } else if m >= WIFI_OK_FROM {
            LayerState::Ok
        } else {
            self.wifi_state
        };
        if new_state != self.wifi_state {
            ev.push(DetectorEvent::StateChanged {
                kind: SampleKind::WifiRssi,
                from: self.wifi_state,
                to: new_state,
                ts_ms,
            });
            self.wifi_state = new_state;
        }
    }

    fn worst(&self) -> Option<SampleKind> {
        let mut best: Option<(u8, usize)> = None;
        for i in WORST_ORDER {
            let s = severity(self.tracks[i].state);
            if s > 0 && best.is_none_or(|(b, _)| s > b) {
                best = Some((s, i));
            }
        }
        best.map(|(_, i)| LATENCY[i])
    }

    /// Max window loss % and max defined window p95 across the four latency kinds.
    fn current_peaks(&self) -> (f64, f64) {
        let mut loss = 0.0_f64;
        let mut rtt = 0.0_f64;
        for t in &self.tracks {
            let (l, p) = window_stats(&t.ring);
            loss = loss.max(l);
            if let Some(p) = p {
                rtt = rtt.max(p);
            }
        }
        (loss, rtt)
    }

    fn step_incident(&mut self, ts_ms: i64, ev: &mut Vec<DetectorEvent>) {
        let all_ok = INCIDENT_KINDS
            .iter()
            .all(|&i| self.tracks[i].state == LayerState::Ok);
        let worst = self.worst();
        let (loss, rtt) = self.current_peaks();
        match self.incident.as_mut() {
            None => {
                if all_ok {
                    return;
                }
                let worst = worst.unwrap_or(SampleKind::Router);
                ev.push(DetectorEvent::IncidentOpened {
                    start_ms: ts_ms,
                    worst,
                });
                ev.push(DetectorEvent::IncidentUpdated {
                    worst,
                    peak_loss_pct: loss,
                    peak_rtt_ms: rtt,
                });
                self.incident = Some(Incident {
                    worst,
                    peak_loss_pct: loss,
                    peak_rtt_ms: rtt,
                });
            }
            Some(inc) => {
                if all_ok {
                    self.incident = None;
                    ev.push(DetectorEvent::IncidentClosed {
                        end_ms: ts_ms,
                        reason: CloseReason::Recovered,
                    });
                    return;
                }
                let worst = worst.unwrap_or(inc.worst);
                if worst != inc.worst || loss > inc.peak_loss_pct || rtt > inc.peak_rtt_ms {
                    inc.worst = worst;
                    inc.peak_loss_pct = inc.peak_loss_pct.max(loss);
                    inc.peak_rtt_ms = inc.peak_rtt_ms.max(rtt);
                    ev.push(DetectorEvent::IncidentUpdated {
                        worst,
                        peak_loss_pct: inc.peak_loss_pct,
                        peak_rtt_ms: inc.peak_rtt_ms,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: i64 = 5_000;

    fn tick(router: Obs, isp: Obs, internet: Obs, dns: Obs) -> Tick {
        Tick {
            ts_ms: 0,
            router,
            isp,
            internet,
            dns,
            wifi_rssi: None,
        }
    }

    fn clean() -> Tick {
        tick(
            Obs::Rtt(4.0),
            Obs::Rtt(12.0),
            Obs::Rtt(19.0),
            Obs::Rtt(12.0),
        )
    }

    /// `n` ticks spaced 5 000 ms apart starting at `start_ms`; `f` builds the payload.
    fn ticks(start_ms: i64, n: usize, f: impl Fn(usize) -> Tick) -> Vec<Tick> {
        (0..n)
            .map(|i| {
                let mut t = f(i);
                t.ts_ms = start_ms + (i as i64) * STEP;
                t
            })
            .collect()
    }

    fn feed(d: &mut Detector, ts: &[Tick]) -> Vec<Vec<DetectorEvent>> {
        ts.iter().map(|t| d.observe(t)).collect()
    }

    fn flat(v: Vec<Vec<DetectorEvent>>) -> Vec<DetectorEvent> {
        v.into_iter().flatten().collect()
    }

    fn opened(evs: &[DetectorEvent]) -> usize {
        evs.iter()
            .filter(|e| matches!(e, DetectorEvent::IncidentOpened { .. }))
            .count()
    }

    fn closed(evs: &[DetectorEvent]) -> usize {
        evs.iter()
            .filter(|e| matches!(e, DetectorEvent::IncidentClosed { .. }))
            .count()
    }

    fn state(d: &Detector, k: SampleKind) -> LayerState {
        d.states()[&k]
    }

    #[test]
    fn clean_ticks_never_open_an_incident() {
        let mut d = Detector::new(Thresholds::default());
        let evs = flat(feed(&mut d, &ticks(0, 100, |_| clean())));
        assert_eq!(opened(&evs), 0);
        assert!(evs.is_empty());
        for (_, s) in d.states() {
            assert_eq!(s, LayerState::Ok);
        }
    }

    #[test]
    fn three_router_timeouts_in_a_row_go_down_and_open_incident() {
        let mut d = Detector::new(Thresholds::default());
        feed(&mut d, &ticks(0, 12, |_| clean()));
        let bad = ticks(60_000, 3, |_| {
            tick(Obs::Timeout, Obs::Rtt(12.0), Obs::Rtt(19.0), Obs::Rtt(12.0))
        });
        let per_tick = feed(&mut d, &bad);
        let all: Vec<_> = per_tick.iter().flatten().cloned().collect();
        assert!(per_tick[2].contains(&DetectorEvent::StateChanged {
            kind: SampleKind::Router,
            from: LayerState::Slow,
            to: LayerState::Down,
            ts_ms: 70_000,
        }));
        assert!(all.contains(&DetectorEvent::IncidentOpened {
            start_ms: 65_000,
            worst: SampleKind::Router
        }));
        assert_eq!(state(&d, SampleKind::Router), LayerState::Down);
    }

    #[test]
    fn single_lost_ping_opens_no_incident() {
        let mut d = Detector::new(Thresholds::default());
        let mut evs = flat(feed(&mut d, &ticks(0, 12, |_| clean())));
        evs.extend(d.observe(&{
            let mut t = tick(Obs::Timeout, Obs::Rtt(12.0), Obs::Rtt(19.0), Obs::Rtt(12.0));
            t.ts_ms = 60_000;
            t
        }));
        evs.extend(flat(feed(&mut d, &ticks(65_000, 12, |_| clean()))));
        assert_eq!(opened(&evs), 0);
        assert_eq!(state(&d, SampleKind::Router), LayerState::Ok);
    }

    #[test]
    fn single_rtt_spike_opens_no_incident() {
        let mut d = Detector::new(Thresholds::default());
        let mut evs = flat(feed(&mut d, &ticks(0, 12, |_| clean())));
        evs.extend(d.observe(&{
            let mut t = tick(
                Obs::Rtt(4.0),
                Obs::Rtt(12.0),
                Obs::Rtt(400.0),
                Obs::Rtt(12.0),
            );
            t.ts_ms = 60_000;
            t
        }));
        evs.extend(flat(feed(&mut d, &ticks(65_000, 12, |_| clean()))));
        assert_eq!(opened(&evs), 0);
        assert_eq!(state(&d, SampleKind::Internet), LayerState::Ok);
    }

    #[test]
    fn two_rtt_spikes_go_slow() {
        let mut d = Detector::new(Thresholds::default());
        feed(&mut d, &ticks(0, 12, |_| clean()));
        let evs = flat(feed(
            &mut d,
            &ticks(60_000, 2, |_| {
                tick(
                    Obs::Rtt(4.0),
                    Obs::Rtt(12.0),
                    Obs::Rtt(400.0),
                    Obs::Rtt(12.0),
                )
            }),
        ));
        assert_eq!(state(&d, SampleKind::Internet), LayerState::Slow);
        assert_eq!(opened(&evs), 1);
    }

    fn router_timeout() -> Tick {
        tick(Obs::Timeout, Obs::Rtt(12.0), Obs::Rtt(19.0), Obs::Rtt(12.0))
    }

    fn router_slow() -> Tick {
        tick(
            Obs::Rtt(40.0),
            Obs::Rtt(12.0),
            Obs::Rtt(19.0),
            Obs::Rtt(12.0),
        )
    }

    /// 12 clean ticks then 3 router timeouts (t = 0..=70_000): Router is Down, incident open.
    fn drive_router_down(d: &mut Detector) {
        feed(d, &ticks(0, 12, |_| clean()));
        feed(d, &ticks(60_000, 3, |_| router_timeout()));
        assert_eq!(state(d, SampleKind::Router), LayerState::Down);
    }

    fn router_change(evs: &[DetectorEvent], from: LayerState, to: LayerState) -> bool {
        evs.iter().any(|e| {
            matches!(e, DetectorEvent::StateChanged { kind: SampleKind::Router, from: f, to: t, .. }
                if *f == from && *t == to)
        })
    }

    #[test]
    fn cold_start_single_timeout_opens_no_incident() {
        let mut d = Detector::new(Thresholds::default());
        let mut all = Vec::new();
        for t in ticks(0, 13, |i| if i == 0 { router_timeout() } else { clean() }) {
            all.extend(d.observe(&t));
            assert_ne!(state(&d, SampleKind::Router), LayerState::Down);
        }
        assert_eq!(opened(&all), 0);
        assert!(all.is_empty());
    }

    #[test]
    fn post_gap_single_timeout_opens_no_incident() {
        let mut d = Detector::new(Thresholds::default());
        feed(&mut d, &ticks(0, 12, |_| clean()));
        let start = 55_000 + 9 * 3_600_000;
        let mut after = Vec::new();
        for t in ticks(
            start,
            13,
            |i| if i == 0 { router_timeout() } else { clean() },
        ) {
            after.extend(d.observe(&t));
            assert_ne!(state(&d, SampleKind::Router), LayerState::Down);
        }
        assert_eq!(opened(&after), 0);
    }

    #[test]
    fn down_recovers_to_slow_after_twelve_calm_ticks() {
        let mut d = Detector::new(Thresholds::default());
        drive_router_down(&mut d);
        // Rtt(40) > 30 ms. The three timeouts keep the window Down for 9 ticks, then they
        // age out: ticks 10..=21 all classify Slow (12 calm ticks), so Slow arrives on tick 21.
        let per_tick = feed(&mut d, &ticks(75_000, 21, |_| router_slow()));
        for (i, evs) in per_tick.iter().enumerate().take(20) {
            assert!(
                !router_change(evs, LayerState::Down, LayerState::Slow),
                "Down->Slow too early on tick {}",
                i + 1
            );
        }
        assert!(router_change(
            &per_tick[20],
            LayerState::Down,
            LayerState::Slow
        ));
        assert_eq!(state(&d, SampleKind::Router), LayerState::Slow);
    }

    #[test]
    fn down_recovers_to_ok_after_24_clean_ticks() {
        let mut d = Detector::new(Thresholds::default());
        drive_router_down(&mut d);
        let per_tick = feed(&mut d, &ticks(75_000, 24, |_| clean()));
        for (i, evs) in per_tick.iter().enumerate().take(23) {
            assert!(
                !router_change(evs, LayerState::Slow, LayerState::Ok),
                "Ok too early on clean tick {}",
                i + 1
            );
            assert_eq!(closed(evs), 0, "closed too early on clean tick {}", i + 1);
        }
        // Down -> Slow happens along the way (tick 21), then Slow -> Ok on tick 24.
        assert!(router_change(
            &per_tick[23],
            LayerState::Slow,
            LayerState::Ok
        ));
        assert!(per_tick[23].contains(&DetectorEvent::IncidentClosed {
            end_ms: 75_000 + 23 * STEP,
            reason: CloseReason::Recovered
        }));
        assert_eq!(state(&d, SampleKind::Router), LayerState::Ok);
    }

    #[test]
    fn slow_needs_clean_window_to_recover() {
        // Invariant: streak >= 24 implies the window is Clean. The streak counts the last 24
        // stored Obs all being Rtt <= threshold (Missing is neither stored nor counted), and
        // the window holds the last 12 stored Obs, so no timeout or over-threshold value can
        // be in it. A Slow window with streak >= 24 is therefore unreachable; this pins the
        // exact recovery tick, with Missing interleaved, so neither rule recovers early.
        let mut d = Detector::new(Thresholds::default());
        feed(
            &mut d,
            &ticks(0, 12, |_| {
                tick(
                    Obs::Rtt(4.0),
                    Obs::Rtt(12.0),
                    Obs::Rtt(200.0),
                    Obs::Rtt(12.0),
                )
            }),
        );
        assert_eq!(state(&d, SampleKind::Internet), LayerState::Slow);
        let mut closes = 0;
        for (i, t) in ticks(60_000, 47, |i| {
            if i % 2 == 0 {
                clean()
            } else {
                tick(Obs::Rtt(4.0), Obs::Rtt(12.0), Obs::Missing, Obs::Rtt(12.0))
            }
        })
        .iter()
        .enumerate()
        {
            let evs = d.observe(t);
            closes += closed(&evs);
            // clean ticks are even indices; the 24th clean tick is index 46
            if i < 46 {
                assert_eq!(
                    state(&d, SampleKind::Internet),
                    LayerState::Slow,
                    "tick {i}"
                );
            }
        }
        assert_eq!(closes, 1);
        assert_eq!(state(&d, SampleKind::Internet), LayerState::Ok);
    }

    #[test]
    fn slow_internet_p95_opens_incident_and_recovers_after_two_clean_windows() {
        let mut d = Detector::new(Thresholds::default());
        let slow = ticks(0, 12, |_| {
            tick(
                Obs::Rtt(4.0),
                Obs::Rtt(12.0),
                Obs::Rtt(200.0),
                Obs::Rtt(12.0),
            )
        });
        let evs = flat(feed(&mut d, &slow));
        assert!(evs.contains(&DetectorEvent::IncidentOpened {
            start_ms: 10_000,
            worst: SampleKind::Internet
        }));
        assert_eq!(state(&d, SampleKind::Internet), LayerState::Slow);
        let per_tick = feed(&mut d, &ticks(60_000, 24, |_| clean()));
        for (i, evs) in per_tick.iter().enumerate().take(23) {
            assert_eq!(closed(evs), 0, "closed too early on clean tick {}", i + 1);
        }
        assert!(per_tick[23].contains(&DetectorEvent::IncidentClosed {
            end_ms: 60_000 + 23 * STEP,
            reason: CloseReason::Recovered
        }));
        assert_eq!(state(&d, SampleKind::Internet), LayerState::Ok);
    }

    #[test]
    fn isp_hop_only_loss_opens_no_incident() {
        let mut d = Detector::new(Thresholds::default());
        let evs = flat(feed(
            &mut d,
            &ticks(0, 40, |i| {
                let isp = if i % 2 == 0 {
                    Obs::Timeout
                } else {
                    Obs::Rtt(90.0)
                };
                tick(Obs::Rtt(4.0), isp, Obs::Rtt(19.0), Obs::Rtt(12.0))
            }),
        ));
        let s = state(&d, SampleKind::Isp);
        assert!(s == LayerState::Slow || s == LayerState::Down);
        assert_eq!(opened(&evs), 0);
    }

    #[test]
    fn sleep_closes_incident_without_extending_it() {
        let mut d = Detector::new(Thresholds::default());
        feed(&mut d, &ticks(0, 12, |_| clean()));
        let bad = ticks(60_000, 3, |_| {
            tick(Obs::Timeout, Obs::Rtt(12.0), Obs::Rtt(19.0), Obs::Rtt(12.0))
        });
        feed(&mut d, &bad);
        let t1 = 70_000;
        let mut wake = clean();
        wake.ts_ms = t1 + 9 * 3_600_000;
        let evs = d.observe(&wake);
        assert_eq!(
            evs[0],
            DetectorEvent::IncidentClosed {
                end_ms: t1,
                reason: CloseReason::Asleep
            }
        );
        assert_eq!(
            evs[1],
            DetectorEvent::StateChanged {
                kind: SampleKind::Router,
                from: LayerState::Down,
                to: LayerState::Asleep,
                ts_ms: t1
            }
        );
        assert!(evs.contains(&DetectorEvent::StateChanged {
            kind: SampleKind::Dns,
            from: LayerState::Asleep,
            to: LayerState::Ok,
            ts_ms: wake.ts_ms
        }));
        assert_eq!(opened(&evs), 0);
        for (_, s) in d.states() {
            assert_eq!(s, LayerState::Ok);
        }
    }

    #[test]
    fn clock_going_backwards_counts_as_a_gap() {
        let mut d = Detector::new(Thresholds::default());
        let mut a = clean();
        a.ts_ms = 100_000;
        assert!(d.observe(&a).is_empty());
        let mut b = clean();
        b.ts_ms = 50_000;
        let evs = d.observe(&b);
        assert!(evs.contains(&DetectorEvent::StateChanged {
            kind: SampleKind::Router,
            from: LayerState::Ok,
            to: LayerState::Asleep,
            ts_ms: 100_000
        }));
    }

    #[test]
    fn missing_isp_obs_is_ignored() {
        let mut d = Detector::new(Thresholds::default());
        let evs = flat(feed(
            &mut d,
            &ticks(0, 30, |_| {
                tick(Obs::Rtt(4.0), Obs::Missing, Obs::Rtt(19.0), Obs::Rtt(12.0))
            }),
        ));
        assert!(evs.is_empty());
        assert_eq!(state(&d, SampleKind::Isp), LayerState::Ok);
    }

    #[test]
    fn weak_wifi_has_hysteresis() {
        let mut d = Detector::new(Thresholds::default());
        let rssi = |start: i64, v: i32| {
            ticks(start, 12, move |_| {
                let mut t = clean();
                t.wifi_rssi = Some(v);
                t
            })
        };
        let mut evs = flat(feed(&mut d, &rssi(0, -80)));
        assert_eq!(state(&d, SampleKind::WifiRssi), LayerState::Slow);
        evs.extend(flat(feed(&mut d, &rssi(60_000, -72))));
        assert_eq!(state(&d, SampleKind::WifiRssi), LayerState::Slow);
        evs.extend(flat(feed(&mut d, &rssi(120_000, -65))));
        assert_eq!(state(&d, SampleKind::WifiRssi), LayerState::Ok);
        assert_eq!(opened(&evs), 0);
        assert!(evs.iter().all(|e| matches!(
            e,
            DetectorEvent::StateChanged {
                kind: SampleKind::WifiRssi,
                ..
            }
        )));
    }

    #[test]
    fn wifi_median_even_count_uses_mean_of_middle_two() {
        let mut d = Detector::new(Thresholds::default());
        // median of [-80, -60] is -70 -> Ok (>= -70), not Slow
        for (i, v) in [-60, -80].into_iter().enumerate() {
            let mut t = clean();
            t.ts_ms = i as i64 * STEP;
            t.wifi_rssi = Some(v);
            d.observe(&t);
        }
        assert_eq!(state(&d, SampleKind::WifiRssi), LayerState::Ok);
    }

    #[test]
    fn nan_and_negative_rtt_do_not_panic() {
        let mut d = Detector::new(Thresholds::default());
        let evs = flat(feed(
            &mut d,
            &ticks(0, 5, |_| {
                tick(
                    Obs::Rtt(f64::NAN),
                    Obs::Rtt(-5.0),
                    Obs::Rtt(f64::INFINITY),
                    Obs::Rtt(f64::NEG_INFINITY),
                )
            }),
        ));
        // non-finite counts as Timeout: Router goes Down after 3 in a row
        assert_eq!(state(&d, SampleKind::Router), LayerState::Down);
        assert_eq!(state(&d, SampleKind::Isp), LayerState::Ok);
        assert_eq!(opened(&evs), 1);
    }

    #[test]
    fn incident_updated_follows_opened_then_only_on_change() {
        let mut d = Detector::new(Thresholds::default());
        feed(&mut d, &ticks(0, 12, |_| clean()));
        let per_tick = feed(
            &mut d,
            &ticks(60_000, 3, |_| {
                tick(Obs::Timeout, Obs::Rtt(12.0), Obs::Rtt(19.0), Obs::Rtt(12.0))
            }),
        );
        // tick 2: Slow (loss 16.7%) opens; tick 3: Down -> loss 25% grows the peak
        assert!(matches!(
            per_tick[1].as_slice(),
            [
                DetectorEvent::StateChanged { .. },
                DetectorEvent::IncidentOpened { .. },
                DetectorEvent::IncidentUpdated { .. }
            ]
        ));
        let upd = per_tick[2]
            .iter()
            .find_map(|e| match e {
                DetectorEvent::IncidentUpdated { peak_loss_pct, .. } => Some(*peak_loss_pct),
                _ => None,
            })
            .expect("peak grew");
        assert!((upd - 25.0).abs() < 1e-9);
        // a further identical tick changes nothing that grows... loss stays 33.3 -> grows once more
        let more = d.observe(&{
            let mut t = tick(Obs::Timeout, Obs::Rtt(12.0), Obs::Rtt(19.0), Obs::Rtt(12.0));
            t.ts_ms = 75_000;
            t
        });
        assert!(more
            .iter()
            .any(|e| matches!(e, DetectorEvent::IncidentUpdated { .. })));
    }

    #[test]
    fn close_now_closes_open_incident_and_reset_clears_silently() {
        let mut d = Detector::new(Thresholds::default());
        assert!(d.close_now(5, CloseReason::Shutdown).is_empty());
        feed(
            &mut d,
            &ticks(0, 4, |_| {
                tick(Obs::Timeout, Obs::Rtt(12.0), Obs::Rtt(19.0), Obs::Rtt(12.0))
            }),
        );
        // Last tick at 15_000; 18_000 is inside the gap limit, so the close is at "now".
        let evs = d.close_now(18_000, CloseReason::NetworkChanged);
        assert_eq!(
            evs,
            vec![DetectorEvent::IncidentClosed {
                end_ms: 18_000,
                reason: CloseReason::NetworkChanged
            }]
        );
        assert_eq!(state(&d, SampleKind::Router), LayerState::Down);
        d.reset();
        assert_eq!(state(&d, SampleKind::Router), LayerState::Ok);
        // after reset the first tick is never a gap
        let mut t = clean();
        t.ts_ms = 1;
        assert!(d.observe(&t).is_empty());
    }

    #[test]
    fn close_now_after_a_gap_ends_at_the_last_sample() {
        // Lid closed mid-incident, woke 9 h later on another network: the
        // incident ends at the last tick (70_000), not at wake time.
        let mut d = Detector::new(Thresholds::default());
        drive_router_down(&mut d);
        let evs = d.close_now(70_000 + 9 * 3_600_000, CloseReason::NetworkChanged);
        assert_eq!(
            evs,
            vec![DetectorEvent::IncidentClosed {
                end_ms: 70_000,
                reason: CloseReason::NetworkChanged
            }]
        );
    }

    #[test]
    fn close_now_with_the_clock_behind_the_last_sample_ends_at_the_last_sample() {
        let mut d = Detector::new(Thresholds::default());
        drive_router_down(&mut d);
        let evs = d.close_now(1_000, CloseReason::Shutdown);
        assert_eq!(
            evs,
            vec![DetectorEvent::IncidentClosed {
                end_ms: 70_000,
                reason: CloseReason::Shutdown
            }]
        );
    }

    #[test]
    fn isp_is_never_the_worst_layer_of_an_incident() {
        // Internet slow opens the incident; the ISP hop is Down at the same
        // time. The incident still names Internet: hop-only evidence never
        // takes the blame (eng review §5.3).
        let mut d = Detector::new(Thresholds::default());
        let evs = flat(feed(
            &mut d,
            &ticks(0, 12, |_| {
                tick(Obs::Rtt(4.0), Obs::Timeout, Obs::Rtt(200.0), Obs::Rtt(12.0))
            }),
        ));
        assert_eq!(state(&d, SampleKind::Isp), LayerState::Down);
        assert_eq!(state(&d, SampleKind::Internet), LayerState::Slow);
        assert_eq!(opened(&evs), 1);
        for e in &evs {
            match e {
                DetectorEvent::IncidentOpened { worst, .. }
                | DetectorEvent::IncidentUpdated { worst, .. } => {
                    assert_eq!(*worst, SampleKind::Internet, "{e:?}")
                }
                _ => {}
            }
        }
    }

    #[test]
    fn close_reason_notes() {
        assert_eq!(CloseReason::Recovered.note(), None);
        assert_eq!(CloseReason::Asleep.note(), Some("asleep"));
        assert_eq!(CloseReason::NetworkChanged.note(), Some("network changed"));
        assert_eq!(CloseReason::Shutdown.note(), Some("monitor stopped"));
    }
}
