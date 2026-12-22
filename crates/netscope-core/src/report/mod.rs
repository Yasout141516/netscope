//! The ISP complaint report and the device inventory (pure).
//!
//! An incident goes into the ISP report only when its verdict of record and
//! its roll-ups show the home side was fine and something past the router was
//! measurably bad ([`exclusion`]). Everything else is counted in `left_out`
//! for the preview and never printed.

pub mod csv;
pub mod words;

pub use csv::inventory_csv;

use serde::{Deserialize, Serialize};

use crate::diagnose::{Confidence, Culprit, Judgement, Verdict};
use crate::history::is_outage;
use crate::model::Layer;
use crate::monitor::Thresholds;
use crate::store::IncidentRow;

/// A layer's figures are bad at this loss, in percent, or above.
const BAD_LOSS_PCT: f64 = 3.0;
/// Below this many recorded hours the report warns that it has little data.
const LITTLE_DATA_HOURS: u32 = 24;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReportPeriod {
    Days7,
    Days30,
}

impl ReportPeriod {
    pub fn days(self) -> u32 {
        match self {
            ReportPeriod::Days7 => 7,
            ReportPeriod::Days30 => 30,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportRequest {
    pub period: ReportPeriod,
    /// Minutes east of UTC, as the UI sends it.
    pub tz_offset_min: i32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Tally {
    pub count: u32,
    pub minutes: u32,
}

/// One layer's `rollup_1m` figures over an incident's window.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerFigures {
    pub loss_pct: f64,
    pub peak_p95_ms: Option<f64>,
    /// Roll-up minutes found; 0 means the layer was not measured.
    pub minutes: u32,
}

impl LayerFigures {
    /// No roll-up minutes: zeros and no p95.
    pub fn unmeasured() -> Self {
        Self {
            loss_pct: 0.0,
            peak_p95_ms: None,
            minutes: 0,
        }
    }

    /// Loss of 3% or more, or a peak p95 over the layer's threshold.
    pub fn bad(&self, threshold_ms: f64) -> bool {
        self.loss_pct >= BAD_LOSS_PCT || self.peak_p95_ms.is_some_and(|p| p > threshold_ms)
    }
}

/// What the store knows about one incident in the period.
#[derive(Debug, Clone, PartialEq)]
pub struct IncidentEvidence {
    pub incident: IncidentRow,
    pub vpn: bool,
    /// The verdict of record, as Diagnose shows it; `None` when it could not
    /// be had.
    pub verdict: Option<Verdict>,
    pub router: LayerFigures,
    pub internet: LayerFigures,
    pub dns: LayerFigures,
    /// Worst one-minute loss fraction (0..=1) on the internet target only,
    /// never router, DNS or the ISP hop: the report's Outage is judged on it
    /// alone. (The Monitor's grid keeps its own cross-kind rule.)
    pub internet_worst_minute_loss: Option<f64>,
}

/// Why an incident is left out of the ISP report. `IspReport::left_out`
/// lists them in this order; the rule's order is in [`exclusion`].
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Exclusion {
    YourSide,
    DnsOnly,
    NothingMeasured,
    Ongoing,
    NoVerdict,
    /// No router roll-ups in the window, so nothing shows the home side was
    /// fine.
    RouterUnmeasured,
}

const EXCLUSIONS: [Exclusion; 6] = [
    Exclusion::YourSide,
    Exclusion::DnsOnly,
    Exclusion::NothingMeasured,
    Exclusion::Ongoing,
    Exclusion::NoVerdict,
    Exclusion::RouterUnmeasured,
];

/// The inclusion rule; first match wins. `None` means the incident goes in.
/// Order: Ongoing, NoVerdict, RouterUnmeasured, YourSide (home layer judged
/// slow or bad, a home culprit, or any router loss or a router p95 over its
/// threshold), DnsOnly, NothingMeasured. The router is held to a stricter
/// standard than [`LayerFigures::bad`] because the report asserts it was fine.
pub fn exclusion(e: &IncidentEvidence, t: &Thresholds) -> Option<Exclusion> {
    if e.incident.end_ms.is_none() {
        return Some(Exclusion::Ongoing);
    }
    let Some(v) = e.verdict.as_ref().filter(|v| has_record(v)) else {
        return Some(Exclusion::NoVerdict);
    };
    // The report says this PC reached its router quickly and without loss
    // throughout: that needs readings, and clean ones.
    let Some((router_loss, router_p95)) = router_reading(&e.router) else {
        return Some(Exclusion::RouterUnmeasured);
    };
    let router_clean = router_loss <= 0.0 && router_p95 <= t.router_ms;
    let home_layer_bad = v.layers.iter().any(|l| {
        matches!(l.layer, Layer::Pc | Layer::Wifi | Layer::Router)
            && matches!(l.judgement, Judgement::Slow | Judgement::Bad)
    });
    if home_layer_bad
        || matches!(v.culprit, Culprit::Pc | Culprit::Wifi | Culprit::Router)
        || !router_clean
    {
        return Some(Exclusion::YourSide);
    }
    // Diagnose said every layer looked fine: the report never contradicts it.
    if v.culprit == Culprit::None && v.confidence == Confidence::High {
        return Some(Exclusion::NothingMeasured);
    }
    let internet_bad = e.internet.bad(t.internet_ms);
    if v.culprit == Culprit::Dns || (!internet_bad && e.dns.bad(t.dns_ms)) {
        return Some(Exclusion::DnsOnly);
    }
    if !internet_bad {
        return Some(Exclusion::NothingMeasured);
    }
    None
}

/// The router's `(loss_pct, peak_p95_ms)`, or `None` when there is nothing to
/// trust: no minutes, no p95, or a figure that is not a finite, non-negative
/// number.
fn router_reading(f: &LayerFigures) -> Option<(f64, f64)> {
    let p95 = f.peak_p95_ms.filter(|p| p.is_finite() && *p >= 0.0)?;
    let loss = f.loss_pct;
    (f.minutes > 0 && loss.is_finite() && loss >= 0.0).then_some((loss, p95))
}

/// A verdict with every layer `NoData` or `NotUsed` judged nothing.
fn has_record(v: &Verdict) -> bool {
    v.layers
        .iter()
        .any(|l| !matches!(l.judgement, Judgement::NoData | Judgement::NotUsed))
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportIncident {
    pub id: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    /// `12 Dec 21:31 – 21:43`, local.
    pub when: String,
    /// `12 min`.
    pub length: String,
    pub outage: bool,
    pub measured: String,
    pub cause: String,
    /// Why it ended early, when it was cut short.
    pub note: Option<String>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeftOut {
    pub reason: Exclusion,
    pub count: u32,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportMeta {
    pub network_label: String,
    pub provider: Option<String>,
    pub generated_ms: i64,
    pub from_ms: i64,
    pub to_ms: i64,
    pub period: ReportPeriod,
    pub tz_offset_min: i32,
    pub recorded_hours: u32,
    pub evening_p95_ms: Option<f64>,
    pub daytime_p95_ms: Option<f64>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IspReport {
    pub meta: ReportMeta,
    pub title: String,
    /// Included incidents only, like everything printed.
    pub outages: Tally,
    pub slow: Tally,
    /// Oldest first.
    pub incidents: Vec<ReportIncident>,
    /// For the preview only; never printed.
    pub left_out: Vec<LeftOut>,
    pub summary: String,
    pub how_to_read: String,
    pub little_data: Option<String>,
    pub plain_text: String,
}

/// Whole minutes, rounded up, between two instants.
pub(crate) fn minutes_between(start_ms: i64, end_ms: i64) -> u32 {
    let ms = end_ms.saturating_sub(start_ms).max(0).unsigned_abs();
    u32::try_from(ms.div_ceil(60_000)).unwrap_or(u32::MAX)
}

pub fn build_isp_report(
    meta: ReportMeta,
    mut evidence: Vec<IncidentEvidence>,
    t: &Thresholds,
) -> IspReport {
    evidence.sort_by_key(|e| (e.incident.start_ms, e.incident.id));
    let mut outages = Tally::default();
    let mut slow = Tally::default();
    let mut left = [0u32; EXCLUSIONS.len()];
    let mut incidents = Vec::new();
    let mut all_high_provider = true;
    let tz = meta.tz_offset_min;
    for e in &evidence {
        if let Some(x) = exclusion(e, t) {
            left[x as usize] += 1;
            continue;
        }
        // Included: closed and with a verdict of record (see `exclusion`).
        let (Some(end_ms), Some(v)) = (e.incident.end_ms, e.verdict.as_ref()) else {
            continue;
        };
        let outage = is_outage(e.internet_worst_minute_loss);
        let tally = if outage { &mut outages } else { &mut slow };
        let minutes = minutes_between(e.incident.start_ms, end_ms);
        tally.count += 1;
        tally.minutes = tally.minutes.saturating_add(minutes);
        all_high_provider &= v.culprit == Culprit::Provider && v.confidence == Confidence::High;
        incidents.push(ReportIncident {
            id: e.incident.id,
            start_ms: e.incident.start_ms,
            end_ms,
            when: words::when_span(e.incident.start_ms, end_ms, tz),
            length: words::length(minutes),
            outage,
            measured: words::measured_line(e, t),
            cause: words::cause_words(v.culprit, v.confidence).to_string(),
            note: words::cut_short_note(e.incident.notes.as_deref()).map(str::to_string),
        });
    }
    let left_out = EXCLUSIONS
        .iter()
        .zip(left)
        .filter(|&(_, count)| count > 0)
        .map(|(&reason, count)| LeftOut { reason, count })
        .collect();
    let provider_fault = !incidents.is_empty() && all_high_provider;
    let summary = words::summary_sentence(&meta, &outages, &slow, provider_fault);
    let little_data =
        (meta.recorded_hours < LITTLE_DATA_HOURS).then(|| words::little_data(meta.recorded_hours));
    let mut report = IspReport {
        title: words::title_line(&meta),
        meta,
        outages,
        slow,
        incidents,
        left_out,
        summary,
        how_to_read: words::HOW_TO_READ.to_string(),
        little_data,
        plain_text: String::new(),
    };
    report.plain_text = words::plain_text(&report);
    report
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::diagnose::{Confidence, Culprit, Judgement, LayerResult, Verdict, LAYER_ORDER};
    use crate::model::{Layer, SampleKind};
    use crate::store::IncidentRow;
    use chrono::TimeZone;

    pub const M: i64 = 60_000;

    /// UTC ms for a 2026 date.
    pub fn at(month: u32, day: u32, h: u32, min: u32) -> i64 {
        chrono::Utc
            .with_ymd_and_hms(2026, month, day, h, min, 0)
            .unwrap()
            .timestamp_millis()
    }

    pub fn verdict(culprit: Culprit, confidence: Confidence) -> Verdict {
        Verdict {
            culprit,
            confidence,
            badge: String::new(),
            headline: String::new(),
            detail: String::new(),
            layers: LAYER_ORDER
                .iter()
                .map(|&layer| LayerResult {
                    layer,
                    judgement: Judgement::Good,
                    measured: String::new(),
                    evidence: String::new(),
                    hop_normal: true,
                })
                .collect(),
        }
    }

    pub fn judge(mut v: Verdict, layer: Layer, j: Judgement) -> Verdict {
        for l in v.layers.iter_mut().filter(|l| l.layer == layer) {
            l.judgement = j;
        }
        v
    }

    pub fn figs(loss_pct: f64, peak_p95_ms: Option<f64>) -> LayerFigures {
        LayerFigures {
            loss_pct,
            peak_p95_ms,
            minutes: 5,
        }
    }

    /// A closed outage, judged high-confidence Provider: internet 12% loss at
    /// 142 ms peak, router 4 ms without loss, DNS fine.
    pub fn ev(id: i64, start_ms: i64, len_ms: i64) -> IncidentEvidence {
        IncidentEvidence {
            incident: IncidentRow {
                id,
                start_ms,
                end_ms: Some(start_ms + len_ms),
                worst: SampleKind::Internet,
                peak_loss_pct: 12.0,
                peak_rtt_ms: 142.0,
                notes: None,
                culprit: Some(Culprit::Provider),
                confidence: Some(Confidence::High),
            },
            vpn: false,
            verdict: Some(verdict(Culprit::Provider, Confidence::High)),
            router: figs(0.0, Some(4.0)),
            internet: figs(12.0, Some(142.0)),
            dns: figs(0.0, Some(20.0)),
            internet_worst_minute_loss: Some(0.5),
        }
    }

    pub fn with_verdict(mut e: IncidentEvidence, v: Verdict) -> IncidentEvidence {
        e.verdict = Some(v);
        e
    }

    /// Slow, not an outage: no minute lost more than a fifth of its samples.
    pub fn slow(mut e: IncidentEvidence) -> IncidentEvidence {
        e.internet_worst_minute_loss = Some(0.05);
        e.internet = figs(4.0, Some(320.0));
        e
    }

    pub fn meta(provider: Option<&str>) -> ReportMeta {
        ReportMeta {
            network_label: "Home".into(),
            provider: provider.map(str::to_string),
            generated_ms: at(12, 13, 9, 0),
            from_ms: at(12, 6, 0, 0),
            to_ms: at(12, 13, 0, 0),
            period: ReportPeriod::Days7,
            tz_offset_min: 0,
            recorded_hours: 160,
            evening_p95_ms: Some(90.0),
            daytime_p95_ms: Some(40.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::diagnose::{Confidence, Culprit, Judgement};
    use crate::model::Layer;
    use crate::monitor::Thresholds;

    fn t() -> Thresholds {
        Thresholds::default()
    }

    fn base() -> IncidentEvidence {
        ev(1, at(12, 12, 21, 31), 12 * M)
    }

    #[test]
    fn home_side_problems_are_left_out() {
        let v = verdict(Culprit::Provider, Confidence::Low);
        for layer in [Layer::Pc, Layer::Wifi, Layer::Router] {
            for j in [Judgement::Slow, Judgement::Bad] {
                let e = with_verdict(base(), judge(v.clone(), layer, j));
                assert_eq!(
                    exclusion(&e, &t()),
                    Some(Exclusion::YourSide),
                    "{layer:?} {j:?}"
                );
            }
        }
        for c in [Culprit::Pc, Culprit::Wifi, Culprit::Router] {
            let e = with_verdict(base(), verdict(c, Confidence::High));
            assert_eq!(exclusion(&e, &t()), Some(Exclusion::YourSide), "{c:?}");
        }
        // Your side wins over DNS: the order of the rule.
        let e = with_verdict(
            base(),
            judge(
                verdict(Culprit::Dns, Confidence::High),
                Layer::Router,
                Judgement::Slow,
            ),
        );
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::YourSide));
        // A slow ISP hop is not the home side.
        let e = with_verdict(
            base(),
            judge(
                verdict(Culprit::Provider, Confidence::High),
                Layer::Isp,
                Judgement::Bad,
            ),
        );
        assert_eq!(exclusion(&e, &t()), None);
    }

    #[test]
    fn router_without_readings_is_left_out() {
        let mut e = base();
        e.router = LayerFigures {
            loss_pct: 0.0,
            peak_p95_ms: None,
            minutes: 0,
        };
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::RouterUnmeasured));
        // After Ongoing and NoVerdict, before YourSide.
        e.verdict = Some(verdict(Culprit::Wifi, Confidence::High));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::RouterUnmeasured));
        e.verdict = None;
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::NoVerdict));
        e.incident.end_ms = None;
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::Ongoing));

        let r = build_isp_report(
            meta(None),
            vec![base(), {
                let mut u = ev(2, at(12, 13, 1, 0), M);
                u.router.minutes = 0;
                u
            }],
            &t(),
        );
        assert_eq!(r.incidents.len(), 1);
        assert_eq!(
            r.left_out,
            vec![LeftOut {
                reason: Exclusion::RouterUnmeasured,
                count: 1
            }]
        );

        // Minutes recorded but no p95: nothing answered to time.
        let mut e = base();
        e.router = figs(0.0, None);
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::RouterUnmeasured));
        // A figure that is not a number proves nothing.
        e.router = figs(f64::NAN, Some(4.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::RouterUnmeasured));
        e.router = figs(0.0, Some(f64::NAN));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::RouterUnmeasured));
    }

    #[test]
    fn router_loss_in_rollups_is_your_side() {
        // The verdict judged the router Good, but its roll-ups show loss.
        let mut e = base();
        e.router = figs(5.0, Some(4.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::YourSide));
        // Or a peak over the router threshold (30 ms).
        e.router = figs(0.0, Some(31.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::YourSide));
        // Any router loss at all is the home side, even under 3%.
        e.router = figs(2.9, Some(4.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::YourSide));
        e.router = figs(0.01, Some(4.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::YourSide));
        // No loss and a peak at the threshold is proof; just over it is not.
        e.router = figs(0.0, Some(30.0));
        assert_eq!(exclusion(&e, &t()), None);
        e.router = figs(0.0, Some(30.5));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::YourSide));
        // Bad router figures win over DNS-only.
        let mut e = with_verdict(base(), verdict(Culprit::Dns, Confidence::High));
        e.router = figs(5.0, Some(4.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::YourSide));
    }

    #[test]
    fn outage_is_judged_on_the_internet_target_only() {
        // DNS lost most of a minute, the internet never crossed the down level.
        let mut e = base();
        e.internet_worst_minute_loss = Some(0.10);
        e.dns = figs(60.0, Some(400.0));
        let r = build_isp_report(meta(None), vec![e], &t());
        assert!(!r.incidents[0].outage);
        assert_eq!(r.outages, Tally::default());
        assert_eq!(r.slow.count, 1);

        let mut e = base();
        e.internet_worst_minute_loss = Some(0.21);
        let r = build_isp_report(meta(None), vec![e], &t());
        assert!(r.incidents[0].outage);
    }

    #[test]
    fn exclusions_index_in_declaration_order() {
        for (i, x) in EXCLUSIONS.iter().enumerate() {
            assert_eq!(*x as usize, i, "{x:?}");
        }
    }

    #[test]
    fn dns_only_incidents_are_left_out() {
        let e = with_verdict(base(), verdict(Culprit::Dns, Confidence::High));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::DnsOnly));

        let mut e = with_verdict(base(), verdict(Culprit::BeyondRouter, Confidence::Low));
        e.internet = figs(0.0, Some(40.0));
        e.dns = figs(10.0, Some(90.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::DnsOnly));
        e.dns = figs(0.0, Some(151.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::DnsOnly));

        // Internet bad as well: the fault is past the router, so it stays.
        let mut e = base();
        e.dns = figs(10.0, Some(400.0));
        assert_eq!(exclusion(&e, &t()), None);
    }

    #[test]
    fn nothing_measured_past_the_router_is_left_out() {
        let mut e = with_verdict(base(), verdict(Culprit::None, Confidence::High));
        e.internet = figs(0.0, Some(40.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::NothingMeasured));
        // At the edges: loss under 3% and p95 at the threshold are not bad.
        e.internet = figs(2.9, Some(150.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::NothingMeasured));
        // Below the High "every layer passed" verdict, bad figures do count.
        let mut e = with_verdict(base(), verdict(Culprit::None, Confidence::Low));
        e.internet = figs(3.0, Some(40.0));
        assert_eq!(exclusion(&e, &t()), None);
        e.internet = figs(0.0, Some(150.5));
        assert_eq!(exclusion(&e, &t()), None);
    }

    #[test]
    fn a_high_confidence_all_clear_verdict_never_enters_the_report() {
        let mut e = with_verdict(base(), verdict(Culprit::None, Confidence::High));
        e.internet = figs(0.0, Some(160.0));
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::NothingMeasured));
    }

    #[test]
    fn open_and_verdictless_incidents_are_left_out() {
        let mut e = base();
        e.incident.end_ms = None;
        e.verdict = None;
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::Ongoing));

        let mut e = base();
        e.verdict = None;
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::NoVerdict));

        let mut v = verdict(Culprit::Provider, Confidence::High);
        for (i, l) in v.layers.iter_mut().enumerate() {
            l.judgement = if i % 2 == 0 {
                Judgement::NoData
            } else {
                Judgement::NotUsed
            };
        }
        let e = with_verdict(base(), v);
        assert_eq!(exclusion(&e, &t()), Some(Exclusion::NoVerdict));

        assert_eq!(exclusion(&base(), &t()), None);
    }

    #[test]
    fn layer_figures_bad_at_three_percent_or_over_the_threshold() {
        assert!(!figs(2.99, Some(30.0)).bad(30.0));
        assert!(figs(3.0, Some(1.0)).bad(30.0));
        assert!(figs(0.0, Some(30.1)).bad(30.0));
        assert!(!figs(0.0, None).bad(30.0));
    }

    #[test]
    fn tallies_count_included_incidents_only() {
        let mut ongoing = ev(5, at(12, 12, 23, 0), 4 * M);
        ongoing.incident.end_ms = None;
        let home = with_verdict(
            ev(4, at(12, 11, 8, 0), 30 * M),
            verdict(Culprit::Wifi, Confidence::High),
        );
        let evidence = vec![
            slow(ev(3, at(12, 10, 20, 0), 9 * M)),
            ev(2, at(12, 9, 19, 0), 2 * M + 30_000), // rounds up to 3
            ongoing,
            ev(1, at(12, 7, 21, 0), 12 * M),
            home,
        ];
        let r = build_isp_report(meta(None), evidence, &t());
        assert_eq!(
            r.outages,
            Tally {
                count: 2,
                minutes: 15
            }
        );
        assert_eq!(
            r.slow,
            Tally {
                count: 1,
                minutes: 9
            }
        );
        let ids: Vec<i64> = r.incidents.iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![1, 2, 3], "oldest first");
        assert!(r.incidents[0].outage && !r.incidents[2].outage);
        assert_eq!(
            r.left_out,
            vec![
                LeftOut {
                    reason: Exclusion::YourSide,
                    count: 1
                },
                LeftOut {
                    reason: Exclusion::Ongoing,
                    count: 1
                },
            ]
        );
        assert!(r
            .summary
            .contains("2 outages (15 minutes in all) and 1 slow period (9 minutes)"));
    }

    #[test]
    fn summary_drops_a_zero_part_and_reads_singular() {
        let r = build_isp_report(meta(None), vec![ev(1, at(12, 7, 21, 0), 60_000)], &t());
        assert!(
            r.summary.starts_with(
                "Between 6 Dec 00:00 and 13 Dec 00:00, the connection had 1 outage (1 minute). \
                 During each one,"
            ),
            "{}",
            r.summary
        );
        let r = build_isp_report(
            meta(None),
            vec![
                slow(ev(1, at(12, 7, 21, 0), 4 * M)),
                slow(ev(2, at(12, 8, 21, 0), 5 * M)),
            ],
            &t(),
        );
        assert!(
            r.summary
                .contains("the connection had 2 slow periods (9 minutes in all). During"),
            "{}",
            r.summary
        );
    }

    #[test]
    fn fault_sentence_only_when_every_incident_is_high_provider() {
        let fault = "The measurements point to a fault inside";
        let two = || {
            vec![
                ev(1, at(12, 7, 21, 0), 12 * M),
                ev(2, at(12, 8, 21, 0), 2 * M),
            ]
        };

        let r = build_isp_report(meta(Some("Acme Broadband")), two(), &t());
        assert_eq!(
            r.summary,
            "Between 6 Dec 00:00 and 13 Dec 00:00, the connection had 2 outages (14 minutes in all). \
             During each one, your router answered normally while the internet past it did not. \
             The measurements point to a fault inside Acme Broadband's network."
        );
        let r = build_isp_report(meta(None), two(), &t());
        assert!(r
            .summary
            .ends_with("a fault inside your provider's network."));

        // One low-confidence Provider among them: measurements only.
        let mut mixed = two();
        mixed[1].verdict = Some(verdict(Culprit::Provider, Confidence::Low));
        let r = build_isp_report(meta(Some("Acme")), mixed, &t());
        assert!(!r.summary.contains(fault), "{}", r.summary);
        assert_eq!(r.incidents[1].cause, "Not determined");

        // A high-confidence culprit past the provider is not a provider fault.
        let mut beyond = two();
        beyond[0].verdict = Some(verdict(Culprit::BeyondProvider, Confidence::High));
        let r = build_isp_report(meta(Some("Acme")), beyond, &t());
        assert!(!r.summary.contains(fault));

        // A left-out incident does not count against it.
        let mut with_home = two();
        with_home.push(with_verdict(
            ev(3, at(12, 9, 21, 0), M),
            verdict(Culprit::Router, Confidence::Low),
        ));
        let r = build_isp_report(meta(Some("Acme")), with_home, &t());
        assert!(r.summary.contains(fault));
    }

    #[test]
    fn report_with_no_incidents_says_so() {
        let home = with_verdict(
            ev(1, at(12, 7, 21, 0), 12 * M),
            verdict(Culprit::Router, Confidence::High),
        );
        let r = build_isp_report(meta(Some("Acme")), vec![home], &t());
        assert_eq!(
            r.summary,
            "No outages or slow periods past your router were recorded in this period."
        );
        assert!(r.incidents.is_empty());
        assert_eq!(
            r.outages,
            Tally {
                count: 0,
                minutes: 0
            }
        );
        assert_eq!(
            r.slow,
            Tally {
                count: 0,
                minutes: 0
            }
        );
        assert!(r.plain_text.contains(&r.summary));
        assert_eq!(r.how_to_read, words::HOW_TO_READ);
    }

    #[test]
    fn report_with_under_a_day_of_data_warns() {
        let mut m = meta(None);
        m.recorded_hours = 5;
        let r = build_isp_report(m.clone(), vec![], &t());
        assert_eq!(
            r.little_data.as_deref(),
            Some("Only 5 hours were recorded in this period.")
        );
        assert!(r
            .plain_text
            .contains("Only 5 hours were recorded in this period."));
        m.recorded_hours = 1;
        let r = build_isp_report(m.clone(), vec![], &t());
        assert_eq!(
            r.little_data.as_deref(),
            Some("Only 1 hour was recorded in this period.")
        );
        m.recorded_hours = 0;
        let r = build_isp_report(m.clone(), vec![], &t());
        assert_eq!(
            r.little_data.as_deref(),
            Some("No hours were recorded in this period.")
        );
        m.recorded_hours = 24;
        assert_eq!(build_isp_report(m, vec![], &t()).little_data, None);
    }

    #[test]
    fn plain_text_has_placeholders_and_no_left_out_counts() {
        let mut m = meta(Some("Acme"));
        m.tz_offset_min = 60;
        let mut cut = slow(ev(2, at(12, 9, 6, 0), 9 * M));
        cut.incident.notes = Some("asleep".into());
        cut.verdict = Some(verdict(Culprit::Provider, Confidence::Low));
        let evidence = vec![
            ev(1, at(12, 7, 20, 31), 12 * M),
            cut,
            with_verdict(
                ev(3, at(12, 9, 21, 0), M),
                verdict(Culprit::Wifi, Confidence::High),
            ),
            with_verdict(
                ev(4, at(12, 10, 21, 0), M),
                verdict(Culprit::Dns, Confidence::High),
            ),
        ];
        let r = build_isp_report(m, evidence, &t());
        assert_eq!(r.left_out.len(), 2);
        let expected = "\
Internet service complaint for Acme: 6 Dec 01:00 to 13 Dec 01:00
Provider: Acme
Customer: [YOUR NAME]
Account: [ACCOUNT NO.]

Between 6 Dec 01:00 and 13 Dec 01:00, the connection had 1 outage (12 minutes) and 1 slow period (9 minutes). During each one, your router answered normally while the internet past it did not.

7 Dec 21:31 – 21:43 · 12 min · Outage · Internet: 12% loss, 142 ms peak. Your router: 4 ms, no loss. · Cause: Inside your provider's network
9 Dec 07:00 – 07:09 · 9 min · Slow · Internet: 4% loss, 320 ms peak. Your router: 4 ms, no loss. Ended when the PC went to sleep. · Cause: Not determined

The router figure shows the home network was working: this PC reached its router quickly and without loss throughout. Replies from the provider's own routers are not counted as proof on their own, because they often answer pings slowly while passing traffic normally.

Measured by NetScope on this PC.
";
        assert_eq!(r.plain_text, expected);
        // The preview and the PDF show these same strings.
        assert_eq!(
            r.title,
            "Internet service complaint for Acme: 6 Dec 01:00 to 13 Dec 01:00"
        );
        assert_eq!(r.incidents[0].when, "7 Dec 21:31 \u{2013} 21:43");
        assert_eq!(r.incidents[0].length, "12 min");
        for word in ["left out", "your side", "DNS only", "#", "**"] {
            assert!(!r.plain_text.contains(word), "{word}");
        }

        let r = build_isp_report(meta(None), vec![], &t());
        assert!(
            r.plain_text.contains("\nProvider: [PROVIDER]\n"),
            "{}",
            r.plain_text
        );
        // No provider: the title is the plain one.
        assert!(r
            .plain_text
            .starts_with("Internet service complaint: 6 Dec 00:00 to 13 Dec 00:00\n"));
    }

    #[test]
    fn plain_text_shows_the_end_date_when_an_incident_crosses_midnight() {
        let e = ev(1, at(12, 12, 23, 30), 75 * M);
        let r = build_isp_report(meta(None), vec![e], &t());
        assert!(
            r.plain_text
                .contains("12 Dec 23:30 \u{2013} 13 Dec 00:45 · 75 min"),
            "{}",
            r.plain_text
        );
    }

    #[test]
    fn report_period_days() {
        assert_eq!(ReportPeriod::Days7.days(), 7);
        assert_eq!(ReportPeriod::Days30.days(), 30);
    }
}
