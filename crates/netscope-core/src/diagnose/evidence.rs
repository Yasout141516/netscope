//! Turns stored samples (or 1-minute roll-ups once raw samples have aged out)
//! into the per-layer evidence the verdict engine reads.

use std::collections::HashMap;

use super::{layer_index, Judgement, LayerEvidence, LayerFacts, LAYER_ORDER};
use crate::history::{nearest_rank, sorted};
use crate::model::{Layer, Sample, SampleKind};
use crate::monitor::detector::{p95_sorted, RING};
use crate::monitor::{Thresholds, TICK_MS};

const MIN_SAMPLES: u32 = 6;
const WIFI_SLOW_BELOW: f64 = crate::wifi::WEAK_BELOW_DBM as f64;
const HEAVY_FRACTION: f64 = 0.8;

#[derive(Clone, Debug, PartialEq)]
pub struct KindStats {
    pub n: u32,
    pub lost: u32,
    pub p95: Option<f64>,
    pub median: Option<f64>,
    /// Samples over the threshold (roll-ups: minutes whose p95 is over it).
    pub over_threshold: u32,
    /// Longest run of consecutive timeouts; `None` when built from roll-ups.
    pub max_timeout_run: Option<u32>,
}

/// Median of an ascending slice.
fn median_sorted(v: &[f64]) -> Option<f64> {
    let n = v.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(v[n / 2]),
        _ => Some((v[n / 2 - 1] + v[n / 2]) / 2.0),
    }
}

/// `samples` must be in `ts_ms` order. A sample without a finite value counts
/// as lost, the same as the detector.
pub fn stats_from_samples(
    samples: &[Sample],
    kind: SampleKind,
    threshold: Option<f64>,
) -> KindStats {
    kind_stats(samples.iter().filter(|s| s.kind == kind), threshold)
}

/// [`stats_from_samples`] over samples already narrowed to one kind.
fn kind_stats<'a>(samples: impl Iterator<Item = &'a Sample>, threshold: Option<f64>) -> KindStats {
    let mut n = 0;
    let mut lost = 0;
    let mut run = 0;
    let mut max_run = 0;
    let mut over = 0;
    let mut vals = Vec::new();
    for smp in samples {
        n += 1;
        match smp.value.filter(|v| smp.ok && v.is_finite()) {
            Some(v) => {
                run = 0;
                vals.push(v);
                if threshold.is_some_and(|t| v > t) {
                    over += 1;
                }
            }
            None => {
                lost += 1;
                run += 1;
                max_run = max_run.max(run);
            }
        }
    }
    let vals = sorted(vals);
    KindStats {
        n,
        lost,
        p95: p95_sorted(&vals),
        median: median_sorted(&vals),
        over_threshold: over,
        max_timeout_run: Some(max_run),
    }
}

/// The window an incident is judged over, shared by the writer at close, the
/// stored-incident diagnosis and the replay tests.
///
/// The detector opens an incident inside its ring, so the bad samples that
/// opened it can start up to `RING - 1` ticks before `start_ms`; it closes
/// only after `RECOVERY_STREAK` clean ticks, which say nothing about the
/// problem. So the window runs from `start_ms - (RING - 1) * TICK` to the last
/// router, internet or DNS sample in `[start_ms, end_ms]` that was not clean
/// (a timeout, or over its threshold), or `end_ms` when there is none (for
/// example when only roll-ups are left). The provider hop never holds an
/// incident open, so it does not move the end either.
pub fn incident_evidence_window(
    start_ms: i64,
    end_ms: i64,
    samples: &[Sample],
    thresholds: &Thresholds,
) -> (i64, i64) {
    let from = start_ms - (RING as i64 - 1) * TICK_MS;
    let limit = |kind: SampleKind| match kind {
        SampleKind::Router => Some(thresholds.router_ms),
        SampleKind::Internet => Some(thresholds.internet_ms),
        SampleKind::Dns => Some(thresholds.dns_ms),
        _ => None,
    };
    let to = samples
        .iter()
        .filter(|s| s.ts_ms >= start_ms && s.ts_ms <= end_ms)
        .filter(|s| {
            limit(s.kind).is_some_and(|t| match s.value.filter(|v| s.ok && v.is_finite()) {
                Some(v) => v > t,
                None => true,
            })
        })
        .map(|s| s.ts_ms)
        .max()
        .unwrap_or(end_ms);
    (from, to)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RollupRow {
    pub kind: SampleKind,
    pub n: u32,
    pub lost: u32,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
}

/// p95 is the nearest-rank p95 over the minute p95s, as Overview does.
/// `over_threshold` counts minutes whose p95 is over `threshold`. (Deviation
/// from the brief's signature, which had no way to pass the threshold.)
pub fn stats_from_rollups(
    rows: &[RollupRow],
    kind: SampleKind,
    threshold: Option<f64>,
) -> KindStats {
    let rows: Vec<&RollupRow> = rows.iter().filter(|r| r.kind == kind).collect();
    let p95s = sorted(rows.iter().filter_map(|r| r.p95).collect());
    let p50s = sorted(rows.iter().filter_map(|r| r.p50).collect());
    KindStats {
        n: rows.iter().map(|r| r.n).sum(),
        lost: rows.iter().map(|r| r.lost).sum(),
        p95: nearest_rank(&p95s, 95),
        median: median_sorted(&p50s),
        over_threshold: threshold.map_or(0, |t| p95s.iter().filter(|&&p| p > t).count() as u32),
        max_timeout_run: None,
    }
}

fn loss_pct(s: &KindStats) -> f64 {
    if s.n == 0 {
        0.0
    } else {
        f64::from(s.lost) / f64::from(s.n) * 100.0
    }
}

/// The layer-judgement rules over an evidence window (RTT kinds only).
pub fn judge(s: &KindStats, threshold: f64) -> Judgement {
    if s.n < MIN_SAMPLES {
        return Judgement::NoData;
    }
    let loss = loss_pct(s);
    if loss > 20.0 || s.max_timeout_run.is_some_and(|r| r >= 3) {
        Judgement::Bad
    } else if (loss >= 3.0 && s.lost >= 2)
        || (s.p95.is_some_and(|p| p > threshold) && s.over_threshold >= 2)
    {
        Judgement::Slow
    } else {
        Judgement::Good
    }
}

pub fn judge_wifi(s: &KindStats, is_wifi: bool) -> Judgement {
    if !is_wifi {
        return Judgement::NotUsed;
    }
    match s.median {
        Some(m) if s.n >= MIN_SAMPLES => {
            if m < WIFI_SLOW_BELOW {
                Judgement::Slow
            } else {
                Judgement::Good
            }
        }
        _ => Judgement::NoData,
    }
}

#[derive(Clone, Debug, Default)]
pub struct PcFacts {
    pub connected: bool,
    pub adapter: Option<String>,
    pub ipv4: Option<String>,
    pub gateway: Option<String>,
    pub wifi_adapter_present: bool,
}

/// `samples` and `rollups` must not both describe the same window: the
/// evidence uses raw samples when any are given and falls back to roll-ups only
/// when there are none. Callers pick one source for the whole window (see
/// `store::diag_read`).
pub struct EvidenceInput<'a> {
    pub samples: &'a [Sample],
    pub rollups: &'a [RollupRow],
    pub thresholds: Thresholds,
    pub is_wifi: bool,
    pub isp_hop_known: bool,
    pub vpn: bool,
    pub peak_throughput_7d: Option<f64>,
    pub pc: PcFacts,
    /// A seconds-long burst (the right-now test), not a monitor window: the
    /// "3 timeouts in a row" rule is off and only loss over 20% is Bad.
    pub burst: bool,
}

pub fn evidence(input: &EvidenceInput) -> LayerEvidence {
    let use_samples = !input.samples.is_empty();
    // One pass over the samples; each kind keeps its time order.
    let mut by_kind: HashMap<SampleKind, Vec<&Sample>> = HashMap::new();
    for smp in input.samples {
        by_kind.entry(smp.kind).or_default().push(smp);
    }
    let of_kind = |kind: SampleKind| by_kind.get(&kind).into_iter().flatten().copied();
    let stats = |kind: SampleKind, thr: Option<f64>| {
        let mut st = if use_samples {
            kind_stats(of_kind(kind), thr)
        } else {
            stats_from_rollups(input.rollups, kind, thr)
        };
        if input.burst {
            st.max_timeout_run = None;
        }
        st
    };
    let t = &input.thresholds;
    let facts = |layer: Layer, judgement: Judgement, st: &KindStats, value: Option<f64>| {
        let has = !matches!(judgement, Judgement::NotUsed);
        LayerFacts {
            layer,
            judgement,
            value,
            loss_pct: (has && st.n > 0).then(|| loss_pct(st)),
            n: if has { st.n } else { 0 },
        }
    };
    let rtt = |layer: Layer, kind: SampleKind, thr: f64| {
        let st = stats(kind, Some(thr));
        facts(layer, judge(&st, thr), &st, st.p95)
    };

    let wifi_st = stats(SampleKind::WifiRssi, None);
    let wifi_j = judge_wifi(&wifi_st, input.is_wifi);
    let mut wifi = facts(Layer::Wifi, wifi_j, &wifi_st, wifi_st.median);
    wifi.loss_pct = None;

    let pc = LayerFacts {
        layer: Layer::Pc,
        judgement: if input.pc.connected {
            Judgement::Good
        } else {
            Judgement::Bad
        },
        value: None,
        loss_pct: None,
        n: 0,
    };

    let mut layers = [pc; 6];
    for (layer, f) in [
        (Layer::Wifi, wifi),
        (
            Layer::Router,
            rtt(Layer::Router, SampleKind::Router, t.router_ms),
        ),
        (Layer::Dns, rtt(Layer::Dns, SampleKind::Dns, t.dns_ms)),
        // No provider hop answers traces: spec §7 merges the ISP into the
        // internet, so the layer is not used rather than unmeasured.
        (
            Layer::Isp,
            if input.isp_hop_known {
                rtt(Layer::Isp, SampleKind::Isp, t.isp_ms)
            } else {
                facts(
                    Layer::Isp,
                    Judgement::NotUsed,
                    &stats(SampleKind::Isp, None),
                    None,
                )
            },
        ),
        (
            Layer::Internet,
            rtt(Layer::Internet, SampleKind::Internet, t.internet_ms),
        ),
    ] {
        layers[layer_index(layer)] = f;
    }
    debug_assert!(LAYER_ORDER
        .iter()
        .enumerate()
        .all(|(i, l)| layers[i].layer == *l));

    let max_throughput = if use_samples {
        of_kind(SampleKind::Throughput)
            .filter(|s| s.ok)
            .filter_map(|s| s.value)
            .reduce(f64::max)
    } else {
        input
            .rollups
            .iter()
            .filter(|r| r.kind == SampleKind::Throughput)
            .filter_map(|r| r.p95)
            .reduce(f64::max)
    };
    let heavy_own_traffic = match (max_throughput, input.peak_throughput_7d) {
        (Some(m), Some(peak)) if peak > 0.0 => m > HEAVY_FRACTION * peak,
        _ => false,
    };

    LayerEvidence {
        layers,
        adapter: input.pc.adapter.clone(),
        ipv4: input.pc.ipv4.clone(),
        gateway: input.pc.gateway.clone(),
        isp_hop_known: input.isp_hop_known,
        vpn: input.vpn,
        heavy_own_traffic,
        wifi_adapter_present: input.pc.wifi_adapter_present,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnose::{verdict, Confidence, Culprit, Mode};

    fn s(kind: SampleKind, i: i64, value: Option<f64>) -> Sample {
        Sample {
            network_id: "n".into(),
            kind,
            ts_ms: i * 5_000,
            value,
            ok: value.is_some(),
        }
    }

    fn series(kind: SampleKind, vals: &[Option<f64>]) -> Vec<Sample> {
        vals.iter()
            .enumerate()
            .map(|(i, v)| s(kind, i as i64, *v))
            .collect()
    }

    fn router(vals: &[Option<f64>]) -> KindStats {
        stats_from_samples(
            &series(SampleKind::Router, vals),
            SampleKind::Router,
            Some(30.0),
        )
    }

    fn input<'a>(samples: &'a [Sample], rollups: &'a [RollupRow]) -> EvidenceInput<'a> {
        EvidenceInput {
            samples,
            rollups,
            thresholds: Thresholds::default(),
            is_wifi: false,
            isp_hop_known: true,
            vpn: false,
            peak_throughput_7d: None,
            pc: PcFacts {
                connected: true,
                ..Default::default()
            },
            burst: false,
        }
    }

    #[test]
    fn stats_count_loss_runs_and_threshold_hits() {
        let mut v = vec![Some(5.0); 4];
        v.extend([None, None, None]);
        v.extend([Some(5.0), Some(40.0), Some(5.0), Some(5.0), Some(5.0)]);
        let st = router(&v);
        assert_eq!(st.n, 12);
        assert_eq!(st.lost, 3);
        assert_eq!(st.max_timeout_run, Some(3));
        assert_eq!(st.over_threshold, 1);
        assert!(st.p95.unwrap() > 5.0);
    }

    #[test]
    fn judge_matches_the_detector_rules() {
        let ok = |n: usize| vec![Some(5.0); n];
        // 3 in a row -> Bad
        let mut v = ok(9);
        v.extend([None, None, None]);
        assert_eq!(judge(&router(&v), 30.0), Judgement::Bad);
        // 1 timeout of 12 -> Good
        let mut v = ok(11);
        v.push(None);
        assert_eq!(judge(&router(&v), 30.0), Judgement::Good);
        // 2 over 30 ms of 12, p95 over 30 -> Slow
        let mut v = ok(10);
        v.extend([Some(50.0), Some(60.0)]);
        assert_eq!(judge(&router(&v), 30.0), Judgement::Slow);
        // 5 samples -> NoData
        assert_eq!(judge(&router(&ok(5)), 30.0), Judgement::NoData);
        // 2 scattered timeouts of 12 (16.7%) -> Slow
        let mut v = ok(12);
        v[2] = None;
        v[8] = None;
        assert_eq!(judge(&router(&v), 30.0), Judgement::Slow);
    }

    fn minute(n: u32, lost: u32, p95: f64) -> RollupRow {
        RollupRow {
            kind: SampleKind::Router,
            n,
            lost,
            p50: Some(p95 / 2.0),
            p95: Some(p95),
        }
    }

    #[test]
    fn rollups_judge_on_loss_and_p95_only() {
        let rows: Vec<_> = (0..10).map(|_| minute(12, 3, 5.0)).collect();
        let st = stats_from_rollups(&rows, SampleKind::Router, Some(30.0));
        assert_eq!((st.n, st.lost), (120, 30));
        assert_eq!(st.max_timeout_run, None);
        assert_eq!(judge(&st, 30.0), Judgement::Bad);
        // Loss-free minutes with a slow p95 in two of them -> Slow.
        let mut rows: Vec<_> = (0..10).map(|_| minute(12, 0, 5.0)).collect();
        rows[3].p95 = Some(80.0);
        rows[4].p95 = Some(90.0);
        let st = stats_from_rollups(&rows, SampleKind::Router, Some(30.0));
        assert_eq!(st.over_threshold, 2);
        assert_eq!(judge(&st, 30.0), Judgement::Slow);
    }

    #[test]
    fn rollup_p95_is_nearest_rank_over_minute_p95s() {
        let rows: Vec<_> = (1..=10).map(|i| minute(12, 0, f64::from(i))).collect();
        let st = stats_from_rollups(&rows, SampleKind::Router, None);
        // rank ceil(0.95 * 10) = 10 -> the largest minute p95.
        assert_eq!(st.p95, Some(10.0));
    }

    #[test]
    fn wifi_median_below_minus_75_is_slow() {
        let w = |v: f64| {
            let smp = series(SampleKind::WifiRssi, &[Some(v); 8]);
            stats_from_samples(&smp, SampleKind::WifiRssi, None)
        };
        assert_eq!(judge_wifi(&w(-80.0), true), Judgement::Slow);
        assert_eq!(judge_wifi(&w(-60.0), true), Judgement::Good);
        assert_eq!(judge_wifi(&w(-80.0), false), Judgement::NotUsed);
        let few = stats_from_samples(
            &series(SampleKind::WifiRssi, &[Some(-80.0); 3]),
            SampleKind::WifiRssi,
            None,
        );
        assert_eq!(judge_wifi(&few, true), Judgement::NoData);
    }

    fn healthy(kind: SampleKind, v: f64) -> Vec<Sample> {
        series(kind, &[Some(v); 60])
    }

    fn all_healthy() -> Vec<Sample> {
        let mut out = healthy(SampleKind::Router, 4.0);
        out.extend(healthy(SampleKind::Isp, 12.0));
        out.extend(healthy(SampleKind::Dns, 12.0));
        out
    }

    #[test]
    fn heavy_own_traffic_lowers_confidence() {
        let mut smp = all_healthy();
        let mut inet = vec![Some(19.0); 20];
        inet.extend(vec![None; 40]);
        smp.extend(series(SampleKind::Internet, &inet));
        smp.extend(series(
            SampleKind::Throughput,
            &[Some(1e6), Some(9e6), Some(2e6)],
        ));
        let mut inp = input(&smp, &[]);
        let calm = verdict(&evidence(&inp), Mode::Now);
        assert_eq!(calm.culprit, Culprit::BeyondProvider);
        assert_eq!(calm.confidence, Confidence::High);
        inp.peak_throughput_7d = Some(10e6);
        let ev = evidence(&inp);
        assert!(ev.heavy_own_traffic);
        assert_eq!(verdict(&ev, Mode::Now).confidence, Confidence::Low);
        inp.peak_throughput_7d = Some(20e6);
        assert!(!evidence(&inp).heavy_own_traffic);
    }

    #[test]
    fn samples_win_over_rollups_when_both_exist() {
        let smp = healthy(SampleKind::Router, 4.0);
        let rows: Vec<_> = (0..10).map(|_| minute(12, 12, 500.0)).collect();
        let ev = evidence(&input(&smp, &rows));
        assert_eq!(ev.facts(Layer::Router).judgement, Judgement::Good);
        assert_eq!(ev.facts(Layer::Router).n, 60);
        let ev = evidence(&input(&[], &rows));
        assert_eq!(ev.facts(Layer::Router).judgement, Judgement::Bad);
        assert_eq!(ev.facts(Layer::Router).n, 120);
    }

    #[test]
    fn pc_is_bad_when_not_connected() {
        let mut inp = input(&[], &[]);
        inp.pc.connected = false;
        let ev = evidence(&inp);
        assert_eq!(ev.facts(Layer::Pc).judgement, Judgement::Bad);
        assert_eq!(ev.facts(Layer::Wifi).judgement, Judgement::NotUsed);
        assert_eq!(ev.facts(Layer::Router).judgement, Judgement::NoData);
    }

    #[test]
    fn an_undiscoverable_provider_hop_merges_into_the_internet() {
        // I2: no provider hop answers traces; every other layer is healthy.
        let mut smp = healthy(SampleKind::Router, 4.0);
        smp.extend(healthy(SampleKind::Dns, 12.0));
        smp.extend(healthy(SampleKind::Internet, 19.0));
        let mut inp = input(&smp, &[]);
        inp.isp_hop_known = false;
        let ev = evidence(&inp);
        assert_eq!(ev.facts(Layer::Isp).judgement, Judgement::NotUsed);
        let v = verdict(&ev, Mode::Now);
        assert_eq!(v.culprit, Culprit::None, "{v:?}");
        assert_eq!(v.confidence, Confidence::High, "{v:?}");
        let isp = &v.layers[crate::diagnose::layer_index(Layer::Isp)];
        assert_eq!(isp.measured, "Not found");
        assert_eq!(
            isp.evidence,
            "Your provider's first hop doesn't answer traces, so it is judged together with the internet."
        );
        // The blame walk still merges a failing internet into "beyond your router".
        let mut smp = healthy(SampleKind::Router, 4.0);
        smp.extend(series(SampleKind::Internet, &[None; 60]));
        let mut inp = input(&smp, &[]);
        inp.isp_hop_known = false;
        let v = verdict(&evidence(&inp), Mode::Now);
        assert_eq!(v.culprit, Culprit::BeyondRouter);
    }

    #[test]
    fn wifi_sentences_do_not_mention_loss() {
        let smp = series(SampleKind::WifiRssi, &[Some(-60.0); 8]);
        let mut inp = input(&smp, &[]);
        inp.is_wifi = true;
        let v = verdict(&evidence(&inp), Mode::Now);
        let wifi = &v.layers[crate::diagnose::layer_index(Layer::Wifi)];
        assert_eq!(wifi.evidence, "Wi-Fi signal looked fine: median -60 dBm.");
    }

    #[test]
    fn the_incident_window_starts_with_the_ring_and_ends_at_the_last_bad_sample() {
        use crate::monitor::detector::{RECOVERY_STREAK, RING};
        use crate::monitor::TICK_MS;
        let t = Thresholds::default();
        let start = 1_000_000;
        // Detector shape: the last bad sample, then RECOVERY_STREAK clean ticks.
        let last_bad = start + 3 * TICK_MS;
        let end = last_bad + i64::from(RECOVERY_STREAK) * TICK_MS;
        let at = |kind, ts, v| Sample {
            network_id: "n".into(),
            kind,
            ts_ms: ts,
            value: v,
            ok: v.is_some(),
        };
        let mut smp = vec![
            at(SampleKind::Router, start, None),
            at(SampleKind::Dns, last_bad, Some(400.0)), // over its threshold
            at(SampleKind::Isp, end - TICK_MS, None),   // the hop never holds it open
            at(SampleKind::Router, end, Some(4.0)),
        ];
        let from = start - (RING as i64 - 1) * TICK_MS;
        assert_eq!(
            incident_evidence_window(start, end, &smp, &t),
            (from, last_bad)
        );
        // Nothing non-clean in the window: the stored end.
        smp.retain(|s| s.kind == SampleKind::Router && s.value.is_some());
        assert_eq!(incident_evidence_window(start, end, &smp, &t), (from, end));
        // A bad sample before the start does not move the end.
        smp.push(at(SampleKind::Router, start - TICK_MS, None));
        assert_eq!(incident_evidence_window(start, end, &smp, &t), (from, end));
    }

    #[test]
    fn zero_peak_throughput_is_not_heavy() {
        let smp = series(SampleKind::Throughput, &[Some(1e6), Some(2e6)]);
        let mut inp = input(&smp, &[]);
        inp.peak_throughput_7d = Some(0.0);
        assert!(!evidence(&inp).heavy_own_traffic);
        inp.peak_throughput_7d = Some(-1.0);
        assert!(!evidence(&inp).heavy_own_traffic);
        inp.peak_throughput_7d = Some(2e6);
        assert!(evidence(&inp).heavy_own_traffic);
    }

    #[test]
    fn loss_boundaries_are_exact() {
        // Exactly 20% (4 of 20, scattered) is not Bad; it is Slow.
        let mut v = vec![Some(5.0); 20];
        for i in [1, 6, 11, 16] {
            v[i] = None;
        }
        assert_eq!(judge(&router(&v), 30.0), Judgement::Slow);
        // Exactly 3% with 2 lost (2 of 66.67 is not exact; use 3 of 100).
        let mut v = vec![Some(5.0); 100];
        for i in [10, 40, 80] {
            v[i] = None;
        }
        assert_eq!(judge(&router(&v), 30.0), Judgement::Slow);
        // Just under 3% (2 of 100) stays Good.
        let mut v = vec![Some(5.0); 100];
        for i in [10, 80] {
            v[i] = None;
        }
        assert_eq!(judge(&router(&v), 30.0), Judgement::Good);
        // 3% needs at least 2 lost: 1 of 33 is 3.03% but a single timeout.
        let mut v = vec![Some(5.0); 33];
        v[7] = None;
        assert_eq!(judge(&router(&v), 30.0), Judgement::Good);
    }

    #[test]
    fn minimum_sample_count_boundary() {
        assert_eq!(judge(&router(&[Some(5.0); 5]), 30.0), Judgement::NoData);
        assert_eq!(judge(&router(&[Some(5.0); 6]), 30.0), Judgement::Good);
    }

    #[test]
    fn rssi_boundary() {
        let w = |v: f64| {
            let smp = series(SampleKind::WifiRssi, &[Some(v); 8]);
            stats_from_samples(&smp, SampleKind::WifiRssi, None)
        };
        assert_eq!(judge_wifi(&w(-75.0), true), Judgement::Good);
        assert_eq!(judge_wifi(&w(-76.0), true), Judgement::Slow);
    }

    #[test]
    fn three_timeouts_in_a_row_with_low_loss_is_bad() {
        // 3 of 40 lost (7.5%, under 20%) but consecutive.
        let mut v = vec![Some(5.0); 40];
        for x in v.iter_mut().skip(20).take(3) {
            *x = None;
        }
        let st = router(&v);
        assert!(loss_pct(&st) < 20.0);
        assert_eq!(judge(&st, 30.0), Judgement::Bad);
    }

    #[test]
    fn a_burst_has_no_timeout_run_rule() {
        // R2: 3 in a row out of 20 is 15% loss; only a monitor window may
        // call that Bad.
        let mut v = vec![None; 3];
        v.extend(vec![Some(5.0); 17]);
        let samples = series(SampleKind::Router, &v);
        let mut i = input(&samples, &[]);
        let j = |i: &EvidenceInput| evidence(i).facts(Layer::Router).judgement;
        assert_eq!(j(&i), Judgement::Bad);
        i.burst = true;
        assert_ne!(j(&i), Judgement::Bad);
        // Fully down is still Bad.
        let down = series(SampleKind::Router, &[None; 12]);
        let mut i = input(&down, &[]);
        i.burst = true;
        assert_eq!(j(&i), Judgement::Bad);
    }
}
