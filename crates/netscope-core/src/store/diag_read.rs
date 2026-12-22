//! Diagnosis reads: rebuilds an incident's verdict from stored evidence and
//! gathers the chart and route trace shown next to it. Read-only; the writer
//! reuses [`window_verdict`] to store a culprit when an incident closes.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::diagnose::{
    evidence, incident_evidence_window, verdict, Culprit, EvidenceInput, Mode, PcFacts, RollupRow,
    Verdict,
};
use crate::model::{Sample, SampleKind};
use crate::monitor::Thresholds;
use crate::net::isp::RouteTrace;

use super::history_read::{incident_end_ms, minute_span};
use super::read::{bucket, incident_row, mean, IncidentRow, BUCKETS, INCIDENT_COLS};
use super::rollup::{floor_minute, DAY_MS, MINUTE_MS, SAMPLE_RETENTION_MS};
use super::StoreError;

const ALL_KINDS: [SampleKind; 6] = [
    SampleKind::Router,
    SampleKind::Isp,
    SampleKind::Internet,
    SampleKind::Dns,
    SampleKind::WifiRssi,
    SampleKind::Throughput,
];
/// Every query below names `network_id` and `kind`, so each is a primary-key
/// range seek (the EXPLAIN QUERY PLAN test pins this).
const RAW_SAMPLES_SQL: &str = "SELECT ts_ms, value, ok FROM samples \
     WHERE network_id = ?1 AND kind = ?2 AND ts_ms >= ?3 AND ts_ms <= ?4 ORDER BY ts_ms";
const ROLLUP_ROWS_SQL: &str = "SELECT minute_ms, n, lost, p50, p95 FROM rollup_1m \
     WHERE network_id = ?1 AND kind = ?2 AND minute_ms >= ?3 AND minute_ms < ?4 ORDER BY minute_ms";
const PEAK_RAW_SQL: &str = "SELECT MAX(value) FROM samples \
     WHERE network_id = ?1 AND kind = 'throughput' AND ok = 1 AND ts_ms >= ?2 AND ts_ms <= ?3";
const PEAK_ROLLUP_SQL: &str = "SELECT MAX(p95) FROM rollup_1m \
     WHERE network_id = ?1 AND kind = 'throughput' AND minute_ms >= ?2 AND minute_ms <= ?3";
/// Stops at the first row found.
const EXISTS_SQL: &str = "SELECT 1 FROM samples \
     WHERE network_id = ?1 AND kind = ?2 AND ts_ms >= ?3 AND ts_ms <= ?4 LIMIT 1";
/// Least context shown on either side of an incident in its chart.
const MIN_CHART_PAD_MS: i64 = 5 * MINUTE_MS;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Chart {
    pub first: SampleKind,
    pub second: SampleKind,
    /// 24 buckets; each the mean of the bucket's values (roll-up p50s for old
    /// windows). `None` when the bucket is empty or all timeouts.
    pub first_values: Vec<Option<f64>>,
    pub second_values: Vec<Option<f64>>,
    pub bucket_ms: i64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Diagnosis {
    pub verdict: Verdict,
    pub incident: Option<IncidentRow>,
    pub from_ms: i64,
    pub to_ms: i64,
    pub chart: Chart,
    pub trace: Option<RouteTrace>,
}

/// Whether a window is judged from raw samples (`true`) or 1-minute roll-ups.
///
/// Rule: raw samples when the window's start is still inside raw retention
/// (7 days before `now_ms`) AND raw rows exist anywhere in `[start, end]`;
/// otherwise roll-ups. The choice is made once per window, so the evidence is
/// never a mix (a half-pruned window falls to roll-ups entirely).
pub(super) fn use_raw(
    c: &Connection,
    network_id: &str,
    start_ms: i64,
    end_ms: i64,
    now_ms: i64,
) -> rusqlite::Result<bool> {
    if start_ms < now_ms - SAMPLE_RETENTION_MS {
        return Ok(false);
    }
    // One primary-key seek per kind; never a scan of the network's rows.
    let mut st = c.prepare_cached(EXISTS_SQL)?;
    for kind in ALL_KINDS {
        if st.exists(params![network_id, kind.as_str(), start_ms, end_ms])? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Every raw sample of `network_id` in `[from, to]`, in time order.
///
/// The rows' `network_id` is left empty: the caller already knows it, nothing
/// that reads these rows looks at it, and a long incident has tens of
/// thousands of rows, so a copy per row was most of the read's allocations.
fn raw_samples(
    c: &Connection,
    network_id: &str,
    from: i64,
    to: i64,
) -> rusqlite::Result<Vec<Sample>> {
    let mut st = c.prepare_cached(RAW_SAMPLES_SQL)?;
    let mut out = Vec::new();
    for kind in ALL_KINDS {
        let rows = st.query_map(params![network_id, kind.as_str(), from, to], |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get::<_, i64>(2)?))
        })?;
        for row in rows {
            let (ts_ms, value, ok) = row?;
            out.push(Sample {
                network_id: String::new(),
                kind,
                ts_ms,
                value,
                ok: ok == 1,
            });
        }
    }
    // Stable: each kind stays in time order.
    out.sort_by_key(|s| s.ts_ms);
    Ok(out)
}

/// `(minute_ms, row)` for the minutes in `[from, to)`, a [`minute_span`].
fn rollup_rows(
    c: &Connection,
    network_id: &str,
    (from, to): (i64, i64),
) -> rusqlite::Result<Vec<(i64, RollupRow)>> {
    let mut st = c.prepare_cached(ROLLUP_ROWS_SQL)?;
    let mut out = Vec::new();
    for kind in ALL_KINDS {
        let rows = st.query_map(params![network_id, kind.as_str(), from, to], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get(3)?,
                r.get(4)?,
            ))
        })?;
        for row in rows {
            let (minute, n, lost, p50, p95) = row?;
            out.push((
                minute,
                RollupRow {
                    kind,
                    n: n.max(0) as u32,
                    lost: lost.max(0) as u32,
                    p50,
                    p95,
                },
            ));
        }
    }
    out.sort_by_key(|(minute, _)| *minute);
    Ok(out)
}

/// Highest throughput (raw sample, or roll-up p95 for aged-out minutes) in the
/// 7 days up to `to_ms`.
pub(super) fn peak_throughput_7d(
    c: &Connection,
    network_id: &str,
    to_ms: i64,
) -> rusqlite::Result<Option<f64>> {
    let from = to_ms - 7 * DAY_MS;
    let raw: Option<f64> =
        c.query_row(PEAK_RAW_SQL, params![network_id, from, to_ms], |r| r.get(0))?;
    let rolled: Option<f64> =
        c.query_row(PEAK_ROLLUP_SQL, params![network_id, from, to_ms], |r| {
            r.get(0)
        })?;
    Ok(match (raw, rolled) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    })
}

/// Where an incident's evidence starts, before any samples are read.
fn window_from(start_ms: i64, end_ms: i64) -> i64 {
    incident_evidence_window(start_ms, end_ms, &[], &Thresholds::default()).0
}

/// Judges an incident over its evidence window ([`incident_evidence_window`]),
/// from raw samples or roll-ups as [`use_raw`] decides, and runs the verdict.
pub(super) fn window_verdict(
    c: &Connection,
    network_id: &str,
    start_ms: i64,
    end_ms: i64,
    vpn: bool,
    now_ms: i64,
    mode: Mode,
) -> rusqlite::Result<Verdict> {
    let raw = use_raw(c, network_id, window_from(start_ms, end_ms), end_ms, now_ms)?;
    judge_window(c, network_id, start_ms, end_ms, vpn, raw, mode)
}

/// [`window_verdict`] with the evidence source already chosen: raw samples
/// when `raw`, else roll-ups.
fn judge_window(
    c: &Connection,
    network_id: &str,
    start_ms: i64,
    end_ms: i64,
    vpn: bool,
    raw: bool,
    mode: Mode,
) -> rusqlite::Result<Verdict> {
    let thresholds = Thresholds::default();
    let from = window_from(start_ms, end_ms);
    let (samples, rollups) = if raw {
        let all = raw_samples(c, network_id, from, end_ms)?;
        let (_, to) = incident_evidence_window(start_ms, end_ms, &all, &thresholds);
        let samples = all.into_iter().filter(|s| s.ts_ms <= to).collect();
        (samples, Vec::new())
    } else {
        // The incident's own minutes, exactly as the Monitor and the report
        // read them. Unlike the raw window there is no lead-in before the
        // minute the incident started in.
        let rows = rollup_rows(c, network_id, minute_span(start_ms, end_ms))?;
        (Vec::new(), rows.into_iter().map(|(_, r)| r).collect())
    };
    let has_kind =
        |k: SampleKind| samples.iter().any(|s| s.kind == k) || rollups.iter().any(|r| r.kind == k);
    let is_wifi = has_kind(SampleKind::WifiRssi);
    let input = EvidenceInput {
        burst: false,
        samples: &samples,
        rollups: &rollups,
        thresholds,
        is_wifi,
        isp_hop_known: has_kind(SampleKind::Isp),
        vpn,
        peak_throughput_7d: peak_throughput_7d(c, network_id, end_ms)?,
        pc: PcFacts {
            connected: true,
            wifi_adapter_present: is_wifi,
            ..Default::default()
        },
    };
    Ok(verdict(&evidence(&input), mode))
}

/// The two series charted next to a verdict: the router, then DNS when DNS is
/// the culprit and the internet otherwise.
fn chart_kinds(culprit: Culprit) -> (SampleKind, SampleKind) {
    let second = if culprit == Culprit::Dns {
        SampleKind::Dns
    } else {
        SampleKind::Internet
    };
    (SampleKind::Router, second)
}

fn chart_width(from: i64, to: i64) -> i64 {
    ((to - from) / BUCKETS as i64).max(1)
}

/// Mean of each of the 24 equal buckets starting at `from`; `None` when empty.
fn bucketize(points: impl Iterator<Item = (i64, f64)>, from: i64, width: i64) -> Vec<Option<f64>> {
    let mut buckets: Vec<Vec<f64>> = vec![Vec::new(); BUCKETS];
    for (ts, v) in points {
        buckets[bucket(ts, from, width)].push(v);
    }
    buckets.iter().map(|b| mean(b)).collect()
}

/// The same chart as an incident's, built from samples already in memory (the
/// right-now diagnosis charts the monitor's last minutes).
pub fn chart_from_samples(samples: &[Sample], from: i64, to: i64, culprit: Culprit) -> Chart {
    let (first, second) = chart_kinds(culprit);
    let width = chart_width(from, to);
    let series = |kind: SampleKind| -> Vec<Option<f64>> {
        bucketize(
            samples
                .iter()
                .filter(|s| s.kind == kind && s.ok && s.ts_ms >= from && s.ts_ms <= to)
                .filter_map(|s| s.value.map(|v| (s.ts_ms, v))),
            from,
            width,
        )
    };
    Chart {
        first,
        second,
        first_values: series(first),
        second_values: series(second),
        bucket_ms: width,
    }
}

fn build_chart(
    c: &Connection,
    network_id: &str,
    from: i64,
    to: i64,
    raw: bool,
    culprit: Culprit,
) -> rusqlite::Result<Chart> {
    let (first, second) = chart_kinds(culprit);
    let width = chart_width(from, to);
    let series = |kind: SampleKind| -> rusqlite::Result<Vec<Option<f64>>> {
        let mut points: Vec<(i64, f64)> = Vec::new();
        if raw {
            let mut st = c.prepare_cached(
                "SELECT ts_ms, value FROM samples \
                 WHERE network_id = ?1 AND kind = ?2 AND ok = 1 AND ts_ms >= ?3 AND ts_ms <= ?4",
            )?;
            let rows = st.query_map(params![network_id, kind.as_str(), from, to], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?))
            })?;
            for row in rows {
                if let (ts, Some(v)) = row? {
                    points.push((ts, v));
                }
            }
        } else {
            let mut st = c.prepare_cached(
                "SELECT minute_ms, p50 FROM rollup_1m \
                 WHERE network_id = ?1 AND kind = ?2 AND minute_ms >= ?3 AND minute_ms <= ?4",
            )?;
            let rows = st.query_map(
                params![network_id, kind.as_str(), floor_minute(from), to],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<f64>>(1)?)),
            )?;
            for row in rows {
                if let (minute, Some(v)) = row? {
                    points.push((minute, v));
                }
            }
        }
        Ok(bucketize(points.into_iter(), from, width))
    };
    Ok(Chart {
        first,
        second,
        first_values: series(first)?,
        second_values: series(second)?,
        bucket_ms: width,
    })
}

fn trace_from_row(ts_ms: i64, json: &str) -> Option<RouteTrace> {
    let hops = serde_json::from_str(json).ok()?;
    Some(RouteTrace { ts_ms, hops })
}

/// The one trace row (`ts_ms, hops_json`) `sql` selects; `None` when there is
/// none or it does not parse.
fn query_trace(
    c: &Connection,
    sql: &str,
    p: impl rusqlite::Params,
) -> rusqlite::Result<Option<RouteTrace>> {
    let row: Option<(i64, String)> = c
        .prepare_cached(sql)?
        .query_row(p, |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(row.and_then(|(ts, j)| trace_from_row(ts, &j)))
}

fn latest_trace_sync(c: &Connection, network_id: &str) -> rusqlite::Result<Option<RouteTrace>> {
    query_trace(
        c,
        "SELECT ts_ms, hops_json FROM traces WHERE network_id = ?1 \
         ORDER BY ts_ms DESC LIMIT 1",
        [network_id],
    )
}

/// Matches every stored trace with a provider hop: `HopRole::Provider`
/// serializes as `"Provider"` (a test pins this). Rows that match are parsed
/// to confirm.
const PROVIDER_LIKE: &str = "%\"Provider\"%";

/// The newest trace that found a provider hop. Incident traces taken during an
/// outage often see nothing past the router; they must not hide the hop.
fn latest_provider_trace_sync(
    c: &Connection,
    network_id: &str,
) -> rusqlite::Result<Option<RouteTrace>> {
    let mut st = c.prepare_cached(
        "SELECT ts_ms, hops_json FROM traces WHERE network_id = ?1 AND hops_json LIKE ?2 \
         ORDER BY ts_ms DESC",
    )?;
    let mut rows = st.query(params![network_id, PROVIDER_LIKE])?;
    while let Some(r) = rows.next()? {
        let trace = trace_from_row(r.get(0)?, &r.get::<_, String>(1)?);
        if let Some(t) = trace.filter(|t| t.provider_hop().is_some()) {
            return Ok(Some(t));
        }
    }
    Ok(None)
}

/// The newest discovery (single-probe) trace: the monitor's own look at the
/// route, which an outage's detailed trace is not.
fn latest_discovery_trace_sync(
    c: &Connection,
    network_id: &str,
) -> rusqlite::Result<Option<RouteTrace>> {
    let mut st = c.prepare_cached(
        "SELECT ts_ms, hops_json FROM traces WHERE network_id = ?1 ORDER BY ts_ms DESC",
    )?;
    let mut rows = st.query(params![network_id])?;
    while let Some(r) = rows.next()? {
        let trace = trace_from_row(r.get(0)?, &r.get::<_, String>(1)?);
        if let Some(t) = trace.filter(|t| !t.is_detailed()) {
            return Ok(Some(t));
        }
    }
    Ok(None)
}

/// The saved trace the right-now test starts from. A discovery trace newer
/// than the newest provider trace wins: the provider hop it lacks is gone, so
/// the old one must not be kept. Otherwise the newest trace with a provider
/// hop, else the newest one, so the test can tell an undiscoverable hop from
/// an outage's blind trace.
pub(super) fn known_trace_sync(
    c: &Connection,
    network_id: &str,
) -> rusqlite::Result<Option<RouteTrace>> {
    let provider = latest_provider_trace_sync(c, network_id)?;
    let discovery = latest_discovery_trace_sync(c, network_id)?;
    match (provider, discovery) {
        (Some(p), Some(d)) if d.ts_ms > p.ts_ms => Ok(Some(d)),
        (Some(p), _) => Ok(Some(p)),
        (None, Some(d)) => Ok(Some(d)),
        (None, None) => latest_trace_sync(c, network_id),
    }
}

/// A trace this long after an incident still shows the route "at that time".
const TRACE_AFTER_MS: i64 = 10 * MINUTE_MS;

/// The route at the incident's time: the stored trace nearest after
/// `start_ms` up to `end_ms + 10 min`, else the latest one before `start_ms`.
fn trace_for_incident(
    c: &Connection,
    network_id: &str,
    start_ms: i64,
    end_ms: i64,
) -> rusqlite::Result<Option<RouteTrace>> {
    if let Some(t) = query_trace(
        c,
        "SELECT ts_ms, hops_json FROM traces WHERE network_id = ?1 AND ts_ms >= ?2 \
         AND ts_ms <= ?3 ORDER BY ts_ms ASC LIMIT 1",
        params![network_id, start_ms, end_ms + TRACE_AFTER_MS],
    )? {
        return Ok(Some(t));
    }
    query_trace(
        c,
        "SELECT ts_ms, hops_json FROM traces WHERE network_id = ?1 AND ts_ms < ?2 \
         ORDER BY ts_ms DESC LIMIT 1",
        params![network_id, start_ms],
    )
}

/// An incident's verdict of record with the window it was judged over.
struct Record {
    incident: IncidentRow,
    vpn: bool,
    verdict: Verdict,
    /// Whether the window was judged from raw samples.
    raw: bool,
    start: i64,
    /// `now_ms` while the incident is open.
    end: i64,
    closed: bool,
}

/// The verdict of record for an incident, plus its row, its VPN flag and
/// whether the window was judged from raw samples. An open incident is judged
/// as "right now" (its window ends at `now_ms`); a closed one as `Mode::Past`.
fn verdict_of_record(
    c: &Connection,
    network_id: &str,
    incident_id: i64,
    now_ms: i64,
) -> Result<Record, StoreError> {
    let (incident, vpn, stored): (IncidentRow, bool, Option<String>) = c
        .query_row(
            &format!(
                "SELECT {INCIDENT_COLS}, vpn, verdict_json FROM incidents \
                 WHERE id = ?1 AND network_id = ?2"
            ),
            params![incident_id, network_id],
            |r| Ok((incident_row(r)?, r.get::<_, i64>(9)? != 0, r.get(10)?)),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    let start = incident.start_ms;
    let closed = incident.end_ms.is_some();
    let end = incident_end_ms(&incident, now_ms);
    let mode = if closed { Mode::Past } else { Mode::Now };
    // While raw samples cover the window the verdict is recomputed, so
    // engine fixes still apply. Once only roll-ups are left, the verdict
    // stored at close is the answer of record: roll-ups have no run rule and
    // can judge the same incident differently.
    let raw = use_raw(c, network_id, window_from(start, end), end, now_ms)?;
    let stored = stored
        .filter(|_| !raw)
        .and_then(|j| serde_json::from_str::<Verdict>(&j).ok());
    let verdict = match stored {
        Some(v) => v,
        None => judge_window(c, network_id, start, end, vpn, raw, mode)?,
    };
    Ok(Record {
        incident,
        vpn,
        verdict,
        raw,
        start,
        end,
        closed,
    })
}

/// The verdict of record for an incident: what Diagnose, Monitor and the
/// report all show for it.
pub(super) fn incident_verdict_sync(
    c: &Connection,
    network_id: &str,
    incident_id: i64,
    now_ms: i64,
) -> Result<(IncidentRow, bool, Verdict), StoreError> {
    let r = verdict_of_record(c, network_id, incident_id, now_ms)?;
    Ok((r.incident, r.vpn, r.verdict))
}

pub(super) fn incident_diagnosis_sync(
    c: &Connection,
    network_id: &str,
    incident_id: i64,
    now_ms: i64,
) -> Result<Diagnosis, StoreError> {
    let Record {
        incident,
        verdict,
        raw,
        start,
        end,
        closed,
        ..
    } = verdict_of_record(c, network_id, incident_id, now_ms)?;
    let pad = ((end - start) / 2).max(MIN_CHART_PAD_MS);
    let from_ms = start - pad;
    let to_ms = if closed { end + pad } else { end };
    let chart = build_chart(c, network_id, from_ms, to_ms, raw, verdict.culprit)?;
    let trace = trace_for_incident(c, network_id, start, end)?;
    Ok(Diagnosis {
        verdict,
        incident: Some(incident),
        from_ms,
        to_ms,
        chart,
        trace,
    })
}

pub(super) fn recent_incidents_sync(
    c: &Connection,
    network_id: &str,
    limit: u32,
) -> rusqlite::Result<Vec<IncidentRow>> {
    c.prepare_cached(&format!(
        "SELECT {INCIDENT_COLS} FROM incidents WHERE network_id = ?1 \
         ORDER BY start_ms DESC, id DESC LIMIT ?2"
    ))?
    .query_map(params![network_id, limit], incident_row)?
    .collect()
}

pub(super) fn recent_window_sync(
    c: &Connection,
    network_id: &str,
    to_ms: i64,
    span_ms: i64,
) -> rusqlite::Result<Vec<Sample>> {
    raw_samples(c, network_id, to_ms - span_ms, to_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::detector::CloseReason;
    use crate::net::isp::{HopRole, TraceHop};
    use crate::store::{open_store, IncidentOp, ReadPool, StoreWriter, WriteBatch};

    struct Fixture {
        _dir: tempfile::TempDir,
        w: StoreWriter,
        pool: ReadPool,
        conn: Connection,
    }

    fn now() -> i64 {
        chrono::Utc::now().timestamp_millis()
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.flush();
        let pool = ReadPool::open(&path).unwrap();
        let conn = Connection::open(&path).unwrap();
        Fixture {
            _dir: dir,
            w,
            pool,
            conn,
        }
    }

    fn sample(net: &str, kind: SampleKind, ts: i64, v: Option<f64>) -> Sample {
        Sample {
            network_id: net.into(),
            kind,
            ts_ms: ts,
            value: v,
            ok: v.is_some(),
        }
    }

    /// 5 minutes of 5 s samples from `t0`: `dead` kinds time out, others are
    /// healthy.
    fn five_minutes(net: &str, t0: i64, dead: &[SampleKind]) -> Vec<Sample> {
        let mut out = Vec::new();
        for i in 0..60 {
            for (kind, v) in [
                (SampleKind::Router, 4.0),
                (SampleKind::Isp, 12.0),
                (SampleKind::Dns, 12.0),
                (SampleKind::Internet, 19.0),
            ] {
                let val = (!dead.contains(&kind)).then_some(v);
                out.push(sample(net, kind, t0 + i * 5_000, val));
            }
        }
        out
    }

    fn open_close(net: &str, start: i64, end: i64) -> Vec<IncidentOp> {
        vec![
            IncidentOp::Open {
                network_id: net.into(),
                start_ms: start,
                worst: SampleKind::Router,
                vpn: false,
            },
            IncidentOp::Close {
                network_id: net.into(),
                end_ms: end,
                reason: CloseReason::Recovered,
            },
        ]
    }

    fn seed_router_incident(f: &Fixture, net: &str, t0: i64) {
        let dead = [
            SampleKind::Router,
            SampleKind::Isp,
            SampleKind::Dns,
            SampleKind::Internet,
        ];
        f.w.send(WriteBatch {
            samples: five_minutes(net, t0, &dead),
            incidents: open_close(net, t0, t0 + 300_000),
            ..Default::default()
        });
        f.w.flush();
    }

    fn incident_id(f: &Fixture) -> i64 {
        f.conn
            .query_row("SELECT id FROM incidents ORDER BY id DESC", [], |r| {
                r.get(0)
            })
            .unwrap()
    }

    fn hop(ttl: u8) -> TraceHop {
        TraceHop {
            ttl,
            addr: Some("192.168.0.1".into()),
            rtt_ms: Some(2.0),
            loss_pct: None,
            role: HopRole::Router,
        }
    }

    #[tokio::test]
    async fn incident_diagnosis_rebuilds_the_verdict_and_chart() {
        let f = fixture();
        let t0 = now() - 3_600_000;
        seed_router_incident(&f, "n", t0);
        f.w.record_trace(
            "n",
            RouteTrace {
                ts_ms: t0 + 10_000,
                hops: vec![hop(1)],
            },
        );
        f.w.flush();
        let d = f
            .pool
            .incident_diagnosis("n", incident_id(&f))
            .await
            .unwrap();
        assert_eq!(d.verdict.culprit, Culprit::Router);
        assert_eq!(d.chart.first, SampleKind::Router);
        assert_eq!(d.chart.second, SampleKind::Internet);
        assert_eq!(d.chart.first_values.len(), 24);
        assert_eq!(d.chart.second_values.len(), 24);
        assert!(
            d.chart.first_values.iter().all(|v| v.is_none()),
            "all timeouts"
        );
        assert!(d.from_ms < t0 && d.to_ms > t0 + 300_000);
        assert_eq!(d.trace.unwrap().ts_ms, t0 + 10_000);
        assert_eq!(d.incident.unwrap().culprit, Some(Culprit::Router));
    }

    #[tokio::test]
    async fn chart_buckets_average_the_raw_values() {
        let f = fixture();
        let t0 = now() - 3_600_000;
        f.w.send(WriteBatch {
            samples: five_minutes("n", t0, &[]),
            incidents: open_close("n", t0, t0 + 300_000),
            ..Default::default()
        });
        f.w.flush();
        let d = f
            .pool
            .incident_diagnosis("n", incident_id(&f))
            .await
            .unwrap();
        let filled: Vec<f64> = d.chart.first_values.iter().flatten().copied().collect();
        assert!(!filled.is_empty() && filled.iter().all(|v| *v == 4.0));
        assert!(
            d.chart.first_values.iter().any(|v| v.is_none()),
            "padding is empty"
        );
        assert_eq!(d.trace, None);
    }

    #[tokio::test]
    async fn old_incident_is_diagnosed_from_rollups() {
        let f = fixture();
        let t0 = now() - 10 * DAY_MS;
        let t0 = floor_minute(t0);
        f.conn
            .execute(
                "INSERT INTO incidents(network_id,start_ms,end_ms,worst_kind) VALUES ('n',?1,?2,'router')",
                params![t0, t0 + 300_000],
            )
            .unwrap();
        for m in 0..5 {
            for (kind, lost, p) in [
                ("router", 12, None),
                ("isp", 12, None),
                ("dns", 12, None),
                ("internet", 12, None),
            ] {
                f.conn
                    .execute(
                        "INSERT INTO rollup_1m VALUES ('n',?1,?2,12,?3,?4,?4,?4)",
                        params![kind, t0 + m * MINUTE_MS, lost, p as Option<f64>],
                    )
                    .unwrap();
            }
        }
        let d = f
            .pool
            .incident_diagnosis("n", incident_id(&f))
            .await
            .unwrap();
        assert_eq!(d.verdict.culprit, Culprit::Router);
        // Chart from roll-up p50: a healthy series reads back its p50.
        f.conn
            .execute(
                "UPDATE rollup_1m SET p50 = 7.0, lost = 0 WHERE kind = 'router'",
                [],
            )
            .unwrap();
        let d = f
            .pool
            .incident_diagnosis("n", incident_id(&f))
            .await
            .unwrap();
        let vals: Vec<f64> = d.chart.first_values.iter().flatten().copied().collect();
        assert!(!vals.is_empty() && vals.iter().all(|v| *v == 7.0));
    }

    #[tokio::test]
    async fn a_rollup_verdict_never_sees_the_minute_after_the_incident() {
        let f = fixture();
        let t0 = floor_minute(now() - 10 * DAY_MS);
        // Ends at t0 + 3 min, the first ms of a minute when the router died.
        f.conn
            .execute(
                "INSERT INTO incidents(network_id,start_ms,end_ms,worst_kind) VALUES ('n',?1,?2,'router')",
                params![t0, t0 + 3 * MINUTE_MS],
            )
            .unwrap();
        for m in 0..4 {
            for (kind, p) in [
                ("router", 4.0),
                ("isp", 12.0),
                ("internet", 19.0),
                ("dns", 12.0),
            ] {
                let lost = if m == 3 && kind == "router" { 12 } else { 0 };
                f.conn
                    .execute(
                        "INSERT INTO rollup_1m VALUES ('n',?1,?2,12,?3,?4,?4,?4)",
                        params![kind, t0 + m * MINUTE_MS, lost, p],
                    )
                    .unwrap();
            }
        }
        let d = f
            .pool
            .incident_diagnosis("n", incident_id(&f))
            .await
            .unwrap();
        assert_eq!(d.verdict.culprit, Culprit::None, "{:?}", d.verdict);
    }

    #[tokio::test]
    async fn diagnosis_of_another_networks_incident_is_not_found() {
        let f = fixture();
        seed_router_incident(&f, "n", now() - 3_600_000);
        let id = incident_id(&f);
        assert!(matches!(
            f.pool.incident_diagnosis("other", id).await,
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            f.pool.incident_diagnosis("n", id + 99).await,
            Err(StoreError::NotFound)
        ));
    }

    #[tokio::test]
    async fn recent_incidents_include_the_open_one_first() {
        let f = fixture();
        let t0 = now() - 3_600_000;
        seed_router_incident(&f, "n", t0);
        f.w.send(WriteBatch {
            incidents: vec![IncidentOp::Open {
                network_id: "n".into(),
                start_ms: t0 + 600_000,
                worst: SampleKind::Dns,
                vpn: false,
            }],
            ..Default::default()
        });
        f.w.flush();
        let rows = f.pool.recent_incidents("n", 10).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].end_ms, None);
        assert_eq!(rows[1].culprit, Some(Culprit::Router));
        assert_eq!(f.pool.recent_incidents("n", 1).await.len(), 1);
        assert!(f.pool.recent_incidents("other", 10).await.is_empty());
    }

    #[tokio::test]
    async fn dns_culprit_charts_dns_lookups() {
        let f = fixture();
        let t0 = now() - 3_600_000;
        f.w.send(WriteBatch {
            samples: five_minutes("n", t0, &[SampleKind::Dns]),
            incidents: open_close("n", t0, t0 + 300_000),
            ..Default::default()
        });
        f.w.flush();
        let d = f
            .pool
            .incident_diagnosis("n", incident_id(&f))
            .await
            .unwrap();
        assert_eq!(d.verdict.culprit, Culprit::Dns);
        assert_eq!(d.chart.second, SampleKind::Dns);
    }

    #[test]
    fn diagnosis_queries_seek_the_primary_key() {
        let f = fixture();
        for (name, sql) in [
            ("exists", EXISTS_SQL),
            ("raw", RAW_SAMPLES_SQL),
            ("rollup", ROLLUP_ROWS_SQL),
            ("peak raw", PEAK_RAW_SQL),
            ("peak rollup", PEAK_ROLLUP_SQL),
        ] {
            let mut st = f
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let args: Vec<Box<dyn rusqlite::ToSql>> = match name {
                "peak raw" | "peak rollup" => vec![Box::new("n"), Box::new(0i64), Box::new(1i64)],
                _ => vec![
                    Box::new("n"),
                    Box::new("router"),
                    Box::new(0i64),
                    Box::new(1i64),
                ],
            };
            let plan: Vec<String> = st
                .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    r.get::<_, String>(3)
                })
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let plan = plan.join(" | ");
            assert!(plan.contains("SEARCH"), "{name}: {plan}");
            assert!(plan.contains("PRIMARY KEY"), "{name}: {plan}");
            assert!(
                !plan.contains("SCAN samples") && !plan.contains("SCAN rollup_1m"),
                "{name}: {plan}"
            );
            assert!(!plan.contains("TEMP B-TREE"), "{name}: {plan}");
        }
    }

    #[tokio::test]
    async fn chart_padding_never_changes_the_verdict() {
        // A short router outage inside a long healthy span: the verdict
        // comes from the incident window only, matching the stored culprit.
        let f = fixture();
        let t0 = now() - 3_600_000;
        let mut samples = five_minutes("n", t0, &[]);
        samples.extend(five_minutes("n", t0 + 300_000, &[]));
        samples.extend(five_minutes("n", t0 + 600_000, &[]));
        let out_start = t0 + 300_000;
        for s in samples.iter_mut() {
            if s.kind == SampleKind::Router && s.ts_ms >= out_start && s.ts_ms < out_start + 60_000
            {
                s.value = None;
                s.ok = false;
            }
        }
        f.w.send(WriteBatch {
            samples,
            incidents: open_close("n", out_start, out_start + 60_000),
            ..Default::default()
        });
        f.w.flush();
        let d = f
            .pool
            .incident_diagnosis("n", incident_id(&f))
            .await
            .unwrap();
        assert_eq!(d.verdict.culprit, Culprit::Router);
        assert_eq!(d.incident.unwrap().culprit, Some(d.verdict.culprit));
    }

    #[tokio::test]
    async fn a_two_tick_outage_is_judged_over_the_ticks_that_opened_it() {
        // I3: the detector opens on the 2nd bad tick and closes 24 clean
        // ticks later. Judged over [start, end] the window is 1 timeout and
        // 24 clean samples per layer, which reads as "every layer was fine".
        use crate::model::Obs;
        use crate::monitor::detector::{Detector, DetectorEvent, Tick};
        use crate::monitor::TICK_MS;
        let f = fixture();
        let t0 = now() - 3_600_000;
        let mut det = Detector::new(Thresholds::default());
        let (mut start, mut end) = (None, None);
        let mut samples = Vec::new();
        for i in 0..80i64 {
            let ts = t0 + i * TICK_MS;
            let bad = i == 30 || i == 31;
            let o = |v: f64| if bad { Obs::Timeout } else { Obs::Rtt(v) };
            let tick = Tick {
                ts_ms: ts,
                router: o(4.0),
                isp: o(12.0),
                internet: o(19.0),
                dns: o(12.0),
                wifi_rssi: None,
            };
            for ev in det.observe(&tick) {
                match ev {
                    DetectorEvent::IncidentOpened { start_ms, .. } => start = Some(start_ms),
                    DetectorEvent::IncidentClosed { end_ms, .. } => end = Some(end_ms),
                    _ => {}
                }
            }
            for (kind, v) in [
                (SampleKind::Router, 4.0),
                (SampleKind::Isp, 12.0),
                (SampleKind::Dns, 12.0),
                (SampleKind::Internet, 19.0),
            ] {
                samples.push(sample("n", kind, ts, (!bad).then_some(v)));
            }
        }
        let (start, end) = (start.expect("opened"), end.expect("closed"));
        f.w.send(WriteBatch {
            samples,
            incidents: open_close("n", start, end),
            ..Default::default()
        });
        f.w.flush();
        let d = f
            .pool
            .incident_diagnosis("n", incident_id(&f))
            .await
            .unwrap();
        assert_ne!(
            (d.verdict.culprit, d.verdict.confidence),
            (Culprit::None, crate::diagnose::Confidence::High),
            "{:?}",
            d.verdict
        );
        assert_eq!(d.verdict.culprit, Culprit::Router, "{:?}", d.verdict);
        assert_eq!(d.incident.unwrap().culprit, Some(Culprit::Router));
    }

    fn seed_aged_dns_incident(f: &Fixture, verdict_json: Option<&str>) -> i64 {
        let t0 = now() - 10 * DAY_MS;
        let t0 = floor_minute(t0);
        f.conn
            .execute(
                "INSERT INTO incidents(network_id,start_ms,end_ms,worst_kind,culprit,confidence,verdict_json) \
                 VALUES ('n',?1,?2,'dns','dns',1.0,?3)",
                params![t0, t0 + 3 * MINUTE_MS, verdict_json],
            )
            .unwrap();
        for m in 0..3i64 {
            for (kind, lost, p) in [
                ("router", 0, 4.0),
                ("isp", 0, 12.0),
                ("internet", 0, 19.0),
                ("dns", [2, 1, 0][m as usize], 12.0),
            ] {
                f.conn
                    .execute(
                        "INSERT INTO rollup_1m VALUES ('n',?1,?2,12,?3,?4,?4,?4)",
                        params![kind, t0 + m * MINUTE_MS, lost, p],
                    )
                    .unwrap();
            }
        }
        incident_id(f)
    }

    /// The verdict stored when a DNS outage closed: 3 timeouts in a row.
    fn dns_high_verdict() -> Verdict {
        let t0 = now() - 3_600_000;
        let mut smp = five_minutes("n", t0, &[]);
        for s in smp.iter_mut().filter(|s| s.kind == SampleKind::Dns).take(3) {
            s.value = None;
            s.ok = false;
        }
        smp.sort_by_key(|s| s.ts_ms);
        let ev = evidence(&EvidenceInput {
            burst: false,
            samples: &smp,
            rollups: &[],
            thresholds: Thresholds::default(),
            is_wifi: false,
            isp_hop_known: true,
            vpn: false,
            peak_throughput_7d: None,
            pc: PcFacts {
                connected: true,
                ..Default::default()
            },
        });
        verdict(&ev, Mode::Past)
    }

    #[tokio::test]
    async fn an_aged_out_incident_serves_its_stored_verdict() {
        // I6: roll-ups have no run rule, so 3 lost of 36 reads as slow DNS,
        // which is always Low. The verdict stored at close is the answer.
        let stored = dns_high_verdict();
        assert_eq!(
            (stored.culprit, stored.confidence),
            (Culprit::Dns, crate::diagnose::Confidence::High)
        );
        let f = fixture();
        let id = seed_aged_dns_incident(&f, None);
        let recomputed = f.pool.incident_diagnosis("n", id).await.unwrap();
        assert_eq!(
            recomputed.verdict.confidence,
            crate::diagnose::Confidence::Low,
            "roll-ups alone judge it differently"
        );
        let f = fixture();
        let json = serde_json::to_string(&stored).unwrap();
        let id = seed_aged_dns_incident(&f, Some(&json));
        let d = f.pool.incident_diagnosis("n", id).await.unwrap();
        assert_eq!(d.verdict, stored);
        assert_eq!(d.chart.second, SampleKind::Dns, "chart still from roll-ups");
        assert!(d.chart.first_values.iter().flatten().all(|v| *v == 4.0));
    }

    #[tokio::test]
    async fn a_window_with_raw_samples_is_recomputed_not_read_back() {
        let f = fixture();
        seed_router_incident(&f, "n", now() - 3_600_000);
        let json = serde_json::to_string(&dns_high_verdict()).unwrap();
        f.conn
            .execute("UPDATE incidents SET verdict_json = ?1", [json])
            .unwrap();
        let d = f
            .pool
            .incident_diagnosis("n", incident_id(&f))
            .await
            .unwrap();
        assert_eq!(d.verdict.culprit, Culprit::Router);
    }

    #[tokio::test]
    async fn the_route_shown_is_from_the_incident_time() {
        // Minor 7: nearest in [start, end + 10 min], else latest before start.
        let f = fixture();
        let t0 = now() - 6 * 3_600_000;
        seed_router_incident(&f, "n", t0);
        let end = t0 + 300_000;
        for ts in [t0 - 3_600_000, end + 3 * 3_600_000] {
            f.w.record_trace(
                "n",
                RouteTrace {
                    ts_ms: ts,
                    hops: vec![hop(1)],
                },
            );
        }
        f.w.flush();
        let id = incident_id(&f);
        let d = f.pool.incident_diagnosis("n", id).await.unwrap();
        assert_eq!(
            d.trace.unwrap().ts_ms,
            t0 - 3_600_000,
            "hours later is not that time"
        );
        f.w.record_trace(
            "n",
            RouteTrace {
                ts_ms: end + 5 * MINUTE_MS,
                hops: vec![hop(1)],
            },
        );
        f.w.flush();
        let d = f.pool.incident_diagnosis("n", id).await.unwrap();
        assert_eq!(d.trace.unwrap().ts_ms, end + 5 * MINUTE_MS);
    }

    #[tokio::test]
    async fn latest_provider_trace_skips_traces_without_a_provider_hop() {
        let f = fixture();
        let t0 = now() - 600_000;
        let mut provider = hop(2);
        provider.addr = Some("203.0.113.9".into());
        provider.role = HopRole::Provider;
        f.w.record_trace(
            "n",
            RouteTrace {
                ts_ms: t0,
                hops: vec![hop(1), provider],
            },
        );
        // A newer incident trace that saw nothing past the router.
        let mut silent = hop(1);
        silent.loss_pct = Some(0.0);
        f.w.record_trace(
            "n",
            RouteTrace {
                ts_ms: t0 + 1000,
                hops: vec![silent],
            },
        );
        f.w.record_trace(
            "m",
            RouteTrace {
                ts_ms: t0,
                hops: vec![hop(1)],
            },
        );
        f.w.flush();
        let newest = |id| latest_trace_sync(&f.conn, id).unwrap().map(|t| t.ts_ms);
        let provider = |id| latest_provider_trace_sync(&f.conn, id).unwrap();
        assert_eq!(newest("n"), Some(t0 + 1000));
        assert_eq!(provider("n").unwrap().ts_ms, t0);
        assert_eq!(provider("m"), None);
        // The right-now test starts from the provider trace, else the newest.
        assert_eq!(f.pool.known_trace("n").await.unwrap().ts_ms, t0);
        assert_eq!(f.pool.known_trace("m").await.unwrap().ts_ms, t0);
        assert_eq!(f.pool.known_trace("other").await, None);
    }

    #[tokio::test]
    async fn a_newer_discovery_trace_without_a_provider_hop_wins_over_an_old_one() {
        // R5: the provider hop found 3 days ago is gone; do not keep it.
        let f = fixture();
        let t0 = now() - 3 * DAY_MS;
        let mut provider = hop(2);
        provider.addr = Some("203.0.113.9".into());
        provider.role = HopRole::Provider;
        f.w.record_trace(
            "n",
            RouteTrace {
                ts_ms: t0,
                hops: vec![hop(1), provider.clone()],
            },
        );
        f.w.record_trace(
            "n",
            RouteTrace {
                ts_ms: t0 + 2 * DAY_MS,
                hops: vec![hop(1)],
            },
        );
        // Network "m": the discovery trace is older than the provider one.
        f.w.record_trace(
            "m",
            RouteTrace {
                ts_ms: t0,
                hops: vec![hop(1)],
            },
        );
        f.w.record_trace(
            "m",
            RouteTrace {
                ts_ms: t0 + 1000,
                hops: vec![hop(1), provider],
            },
        );
        f.w.flush();
        let n = f.pool.known_trace("n").await.unwrap();
        assert_eq!(n.ts_ms, t0 + 2 * DAY_MS);
        assert!(n.provider_hop().is_none());
        let m = f.pool.known_trace("m").await.unwrap();
        assert_eq!(m.ts_ms, t0 + 1000);
        assert!(m.provider_hop().is_some());
    }

    #[test]
    fn the_provider_prefilter_matches_the_serialized_role() {
        assert_eq!(
            serde_json::to_string(&HopRole::Provider).unwrap(),
            "\"Provider\""
        );
        let mut provider = hop(2);
        provider.role = HopRole::Provider;
        let with = serde_json::to_string(&vec![hop(1), provider]).unwrap();
        let without = serde_json::to_string(&vec![hop(1)]).unwrap();
        let f = fixture();
        let like = |json: &str| -> bool {
            f.conn
                .query_row("SELECT ?1 LIKE ?2", params![json, PROVIDER_LIKE], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        assert!(like(&with), "{with}");
        assert!(!like(&without), "{without}");
    }

    #[tokio::test]
    async fn latest_trace_and_recent_window() {
        let f = fixture();
        let t0 = now() - 600_000;
        for ts in [t0, t0 + 1000] {
            f.w.record_trace(
                "n",
                RouteTrace {
                    ts_ms: ts,
                    hops: vec![hop(1)],
                },
            );
        }
        f.w.send(WriteBatch {
            samples: vec![
                sample("n", SampleKind::Throughput, t0, Some(5e6)),
                sample("n", SampleKind::Router, t0, Some(4.0)),
                sample("n", SampleKind::Router, t0 - 500_000, Some(4.0)),
            ],
            ..Default::default()
        });
        f.w.flush();
        let newest = |id| latest_trace_sync(&f.conn, id).unwrap().map(|t| t.ts_ms);
        assert_eq!(newest("n"), Some(t0 + 1000));
        assert_eq!(newest("other"), None);
        let samples = f.pool.recent_window("n", t0 + 60_000, 120_000).await;
        assert_eq!(samples.len(), 2);
        let peak = f.pool.peak_throughput_7d("n", t0 + 60_000).await;
        assert_eq!(peak, Some(5e6));
    }

    #[test]
    fn raw_rows_allocate_no_network_id() {
        let f = fixture();
        let t0 = now() - 600_000;
        f.w.send(WriteBatch {
            samples: five_minutes("n", t0, &[]),
            ..Default::default()
        });
        f.w.flush();
        let rows = raw_samples(&f.conn, "n", t0, t0 + 300_000).unwrap();
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|s| s.network_id.capacity() == 0));
    }
}
