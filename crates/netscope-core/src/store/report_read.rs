//! The ISP report's read: the incidents in the period with the figures the
//! report judges them on. Read-only.

use rusqlite::{params, Connection, OptionalExtension};

use crate::history::{band_p95, DAYTIME, EVENING};
use crate::monitor::Thresholds;
use crate::report::{
    build_isp_report, IncidentEvidence, IspReport, LayerFigures, ReportMeta, ReportRequest,
};

use super::diag_read::incident_verdict_sync;
use super::history_read::{incident_minute_span, internet_p95s, measured_rows};
use super::read::{incident_row, IncidentRow, ReadPool, INCIDENT_COLS};
use super::rollup::DAY_MS;
use super::StoreError;

/// Hours (local clock hours at the request's offset) with at least one
/// minute that measured something.
const RECORDED_HOURS_SQL: &str = concat!(
    "SELECT COUNT(DISTINCT (minute_ms + ?4) / 3600000) FROM rollup_1m \
     WHERE network_id = ?1 AND ",
    measured_rows!(),
    " AND minute_ms >= ?2 AND minute_ms <= ?3"
);
/// Per kind, over one incident's minutes `[?2, ?3)`, with the kind's worst
/// minute. The ISP hop is never selected.
const LAYER_FIGURES_SQL: &str = concat!(
    "SELECT kind, SUM(lost), SUM(n), MAX(p95), COUNT(*), MAX(CAST(lost AS REAL) / n) \
     FROM rollup_1m WHERE network_id = ?1 AND ",
    measured_rows!(),
    " AND minute_ms >= ?2 AND minute_ms < ?3 GROUP BY kind"
);

/// One kind's figures: `Σlost / Σn × 100`, the highest p95 and the minute
/// count. No minutes measured gives zeros and no p95, never a division.
fn figures(lost: i64, n: i64, p95: Option<f64>, minutes: i64) -> LayerFigures {
    if n <= 0 {
        return LayerFigures::unmeasured();
    }
    LayerFigures {
        loss_pct: lost as f64 / n as f64 * 100.0,
        peak_p95_ms: p95.filter(|p| p.is_finite()),
        minutes: u32::try_from(minutes).unwrap_or(u32::MAX),
    }
}

fn incident_evidence(
    c: &Connection,
    network_id: &str,
    incident: IncidentRow,
    now_ms: i64,
) -> Result<IncidentEvidence, StoreError> {
    // An ongoing incident is left out as Ongoing before anything else is
    // looked at, so none of its figures or its verdict are read.
    if incident.end_ms.is_none() {
        return Ok(IncidentEvidence {
            incident,
            vpn: false,
            verdict: None,
            router: LayerFigures::unmeasured(),
            internet: LayerFigures::unmeasured(),
            dns: LayerFigures::unmeasured(),
            internet_worst_minute_loss: None,
        });
    }
    let (start, end) = incident_minute_span(&incident, now_ms);
    let (mut router, mut internet, mut dns) = Default::default();
    let mut internet_worst_minute_loss = None;
    {
        let mut st = c.prepare_cached(LAYER_FIGURES_SQL)?;
        let rows = st.query_map(params![network_id, start, end], |r| {
            Ok((
                r.get::<_, String>(0)?,
                figures(r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?),
                r.get::<_, Option<f64>>(5)?,
            ))
        })?;
        for row in rows {
            let (kind, f, worst) = row?;
            match kind.as_str() {
                "router" => router = Some(f),
                "internet" => {
                    internet = Some(f);
                    internet_worst_minute_loss = worst;
                }
                "dns" => dns = Some(f),
                _ => {}
            }
        }
    }
    // A verdict that cannot be had leaves the incident out of the report; the
    // error is logged, never the incident's content.
    let (vpn, verdict) = match incident_verdict_sync(c, network_id, incident.id, now_ms) {
        Ok((_, vpn, v)) => (vpn, Some(v)),
        Err(e) => {
            tracing::warn!(error = %e, incident_id = incident.id, "verdict read failed");
            (false, None)
        }
    };
    Ok(IncidentEvidence {
        incident,
        vpn,
        verdict,
        router: router.unwrap_or_else(LayerFigures::unmeasured),
        internet: internet.unwrap_or_else(LayerFigures::unmeasured),
        dns: dns.unwrap_or_else(LayerFigures::unmeasured),
        internet_worst_minute_loss,
    })
}

fn isp_report_sync(
    c: &Connection,
    network_id: &str,
    req: &ReportRequest,
    provider: Option<String>,
    now_ms: i64,
) -> Result<IspReport, StoreError> {
    // One snapshot for every query below.
    let tx = c.unchecked_transaction()?;
    // The label the Overview shows.
    let network_label: String = tx
        .query_row(
            "SELECT label FROM networks WHERE network_id = ?1",
            [network_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    let from_ms = now_ms - i64::from(req.period.days()) * DAY_MS;
    let tz_ms = i64::from(req.tz_offset_min) * 60_000;

    let incidents: Vec<IncidentRow> = tx
        .prepare_cached(&format!(
            "SELECT {INCIDENT_COLS} FROM incidents WHERE network_id = ?1 \
             AND start_ms <= ?3 AND (end_ms IS NULL OR end_ms >= ?2) \
             ORDER BY start_ms, id"
        ))?
        .query_map(params![network_id, from_ms, now_ms], incident_row)?
        .collect::<rusqlite::Result<_>>()?;
    let evidence = incidents
        .into_iter()
        .map(|i| incident_evidence(&tx, network_id, i, now_ms))
        .collect::<Result<Vec<_>, _>>()?;

    let recorded_hours: i64 = tx
        .prepare_cached(RECORDED_HOURS_SQL)?
        .query_row(params![network_id, from_ms, now_ms, tz_ms], |r| r.get(0))?;
    let p95s = internet_p95s(&tx, network_id, from_ms, now_ms + 1)?;
    tx.commit()?;

    let meta = ReportMeta {
        network_label,
        provider,
        generated_ms: now_ms,
        from_ms,
        to_ms: now_ms,
        period: req.period,
        tz_offset_min: req.tz_offset_min,
        recorded_hours: u32::try_from(recorded_hours).unwrap_or(u32::MAX),
        evening_p95_ms: band_p95(&p95s, req.tz_offset_min, EVENING),
        daytime_p95_ms: band_p95(&p95s, req.tz_offset_min, DAYTIME),
    };
    Ok(build_isp_report(meta, evidence, &Thresholds::default()))
}

impl ReadPool {
    /// The ISP report for the incidents overlapping `[now − period, now]`,
    /// ongoing ones included (the report leaves them out and counts them).
    /// `NotFound` for an unknown network. The caller clamps `tz_offset_min`.
    pub async fn isp_report(
        &self,
        network_id: &str,
        req: ReportRequest,
        provider: Option<String>,
        now_ms: i64,
    ) -> Result<IspReport, StoreError> {
        let id = network_id.to_string();
        self.run(move |c| isp_report_sync(c, &id, &req, provider, now_ms))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{Exclusion, ReportPeriod};
    use crate::store::open_store;
    use crate::store::rollup::{HOUR_MS as HOUR, MINUTE_MS as MIN};
    const NOW: i64 = 1_700_000_000_000 - 1_700_000_000_000 % HOUR + 40 * 24 * HOUR;

    struct Fixture {
        _dir: tempfile::TempDir,
        pool: ReadPool,
        conn: Connection,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.flush();
        drop(w);
        let f = Fixture {
            pool: ReadPool::open(&path).unwrap(),
            conn: Connection::open(&path).unwrap(),
            _dir: dir,
        };
        f.conn
            .execute(
                "INSERT INTO networks VALUES ('n', 'Home Wi-Fi', 'home', ?1, ?1)",
                [NOW - 40 * 24 * HOUR],
            )
            .unwrap();
        f
    }

    impl Fixture {
        fn rollup(&self, kind: &str, minute: i64, n: i64, lost: i64, p95: f64) {
            self.conn
                .execute(
                    "INSERT INTO rollup_1m VALUES ('n',?1,?2,?3,?4,?5,?5,?5)",
                    params![kind, minute, n, lost, p95],
                )
                .unwrap();
        }

        fn incident(&self, start: i64, end: Option<i64>) -> i64 {
            self.conn
                .execute(
                    "INSERT INTO incidents(network_id,start_ms,end_ms,worst_kind) \
                     VALUES ('n',?1,?2,'internet')",
                    params![start, end],
                )
                .unwrap();
            self.conn.last_insert_rowid()
        }

        /// A router that was fine and an internet target that dropped half
        /// its probes, for five minutes from `start`.
        fn provider_trouble(&self, start: i64) -> i64 {
            for m in 0..5 {
                let t = start + m * MIN;
                self.rollup("router", t, 12, 0, 5.0);
                self.rollup("isp", t, 12, 0, 20.0);
                self.rollup("internet", t, 12, 6, 200.0);
                self.rollup("dns", t, 12, 0, 20.0);
            }
            self.incident(start, Some(start + 5 * MIN))
        }
    }

    fn req(period: ReportPeriod) -> ReportRequest {
        ReportRequest {
            period,
            tz_offset_min: 0,
        }
    }

    #[tokio::test]
    async fn isp_report_uses_the_same_verdict_as_diagnose() {
        let f = fixture();
        let id = f.provider_trouble(NOW - 2 * HOUR);
        let d = f.pool.incident_diagnosis("n", id).await.unwrap();
        let r = f
            .pool
            .isp_report("n", req(ReportPeriod::Days7), None, NOW)
            .await
            .unwrap();
        assert_eq!(r.incidents.len(), 1, "left out: {:?}", r.left_out);
        assert_eq!(r.incidents[0].id, id);
        assert_eq!(d.verdict.confidence, crate::diagnose::Confidence::High);
        let e = incident_evidence(&f.conn, "n", incident_row_of(&f, id), NOW).unwrap();
        let v = e.verdict.expect("a verdict of record");
        assert_eq!(
            (v.culprit, v.confidence),
            (d.verdict.culprit, d.verdict.confidence)
        );
        assert_eq!(
            r.incidents[0].cause,
            crate::report::words::cause_words(d.verdict.culprit, d.verdict.confidence)
        );
        assert_eq!(r.meta.network_label, "Home Wi-Fi");
        assert_eq!(r.outages.count, 1);
    }

    #[tokio::test]
    async fn isp_report_counts_recorded_hours() {
        let f = fixture();
        let h = NOW - 30 * HOUR;
        // Hour 0: router, two minutes. Hour 1: internet. Hour 2: the ISP hop
        // alone and a DNS minute that measured nothing. Hour 3: DNS.
        f.rollup("router", h, 12, 0, 5.0);
        f.rollup("router", h + MIN, 12, 0, 5.0);
        f.rollup("internet", h + HOUR + 10 * MIN, 12, 0, 20.0);
        f.rollup("isp", h + 2 * HOUR, 12, 0, 20.0);
        f.rollup("dns", h + 2 * HOUR + MIN, 0, 0, 0.0);
        f.rollup("dns", h + 3 * HOUR, 12, 0, 20.0);
        // Before the period.
        f.rollup("router", NOW - 8 * 24 * HOUR, 12, 0, 5.0);
        let r = f
            .pool
            .isp_report("n", req(ReportPeriod::Days7), None, NOW)
            .await
            .unwrap();
        assert_eq!(r.meta.recorded_hours, 3);
        assert_eq!(r.meta.to_ms, NOW);
        assert_eq!(r.meta.from_ms, NOW - 7 * 24 * HOUR);
        assert!(r.little_data.is_some());
    }

    #[tokio::test]
    async fn recorded_hours_are_local_clock_hours() {
        let f = fixture();
        let h = NOW - 30 * HOUR;
        f.rollup("router", h + 20 * MIN, 12, 0, 5.0);
        f.rollup("router", h + 40 * MIN, 12, 0, 5.0);
        let hours = |tz| {
            let r = ReportRequest {
                period: ReportPeriod::Days7,
                tz_offset_min: tz,
            };
            f.pool.isp_report("n", r, None, NOW)
        };
        assert_eq!(hours(0).await.unwrap().meta.recorded_hours, 1);
        assert_eq!(hours(30).await.unwrap().meta.recorded_hours, 2);
    }

    #[tokio::test]
    async fn isp_report_period_30_days_reaches_older_incidents() {
        let f = fixture();
        f.provider_trouble(NOW - 20 * 24 * HOUR);
        let week = f
            .pool
            .isp_report("n", req(ReportPeriod::Days7), None, NOW)
            .await
            .unwrap();
        assert!(week.incidents.is_empty() && week.left_out.is_empty());
        let month = f
            .pool
            .isp_report("n", req(ReportPeriod::Days30), None, NOW)
            .await
            .unwrap();
        assert_eq!(month.incidents.len(), 1);
        // Older than the period altogether.
        f.provider_trouble(NOW - 35 * 24 * HOUR);
        let again = f
            .pool
            .isp_report("n", req(ReportPeriod::Days30), None, NOW)
            .await
            .unwrap();
        assert_eq!(again.incidents.len(), 1);
    }

    #[tokio::test]
    async fn router_loss_in_the_minute_the_incident_starts_in_keeps_it_out() {
        let f = fixture();
        let m = NOW - 2 * HOUR;
        // Starts 35 s into the first minute, which holds the only router loss.
        f.rollup("router", m, 12, 3, 5.0);
        for k in 1..5 {
            f.rollup("router", m + k * MIN, 12, 0, 5.0);
        }
        for k in 0..5 {
            f.rollup("internet", m + k * MIN, 12, 6, 200.0);
            f.rollup("dns", m + k * MIN, 12, 0, 20.0);
        }
        let id = f.incident(m + 35_000, Some(m + 5 * MIN));
        // The figures see the start minute's loss.
        let e = incident_evidence(&f.conn, "n", incident_row_of(&f, id), NOW).unwrap();
        assert_eq!(e.router.minutes, 5);
        assert_eq!(e.router.loss_pct, 5.0);
        let r = f
            .pool
            .isp_report("n", req(ReportPeriod::Days7), None, NOW)
            .await
            .unwrap();
        assert!(r.incidents.is_empty());
        assert_eq!(r.left_out.len(), 1);
        assert_eq!(r.left_out[0].reason, Exclusion::YourSide);
    }

    #[tokio::test]
    async fn a_lossy_router_minute_after_the_incident_does_not_leave_it_out() {
        let f = fixture();
        let m = NOW - 2 * HOUR;
        // Ends at m + 5 min, the first ms of this lossy router minute. The
        // verdict (from roll-ups) and the figures must both stop before it.
        f.provider_trouble(m);
        f.rollup("router", m + 5 * MIN, 12, 3, 5.0);
        let r = f
            .pool
            .isp_report("n", req(ReportPeriod::Days7), None, NOW)
            .await
            .unwrap();
        assert_eq!(r.incidents.len(), 1, "left out: {:?}", r.left_out);
    }

    #[test]
    fn a_minute_that_starts_at_the_incident_end_is_not_in_the_figures() {
        let f = fixture();
        let m = NOW - 2 * HOUR;
        // Ends at m + 5 min, the first ms of these bad minutes.
        let id = f.provider_trouble(m);
        f.rollup("router", m + 5 * MIN, 12, 3, 5.0);
        f.rollup("internet", m + 5 * MIN, 12, 12, 900.0);
        f.rollup("dns", m + 5 * MIN, 12, 12, 900.0);
        let e = incident_evidence(&f.conn, "n", incident_row_of(&f, id), NOW).unwrap();
        assert_eq!((e.router.minutes, e.router.loss_pct), (5, 0.0));
        assert_eq!(e.internet.minutes, 5);
        assert_eq!(e.internet.peak_p95_ms, Some(200.0));
        assert_eq!(e.internet_worst_minute_loss, Some(0.5));
        assert_eq!((e.dns.minutes, e.dns.loss_pct), (5, 0.0));
    }

    #[test]
    fn an_incident_inside_one_minute_counts_that_minute() {
        let f = fixture();
        let t = NOW - HOUR;
        f.rollup("router", t, 12, 0, 5.0);
        f.rollup("router", t + MIN, 12, 0, 5.0);
        let inside = f.incident(t + 10_000, Some(t + 40_000));
        let e = incident_evidence(&f.conn, "n", incident_row_of(&f, inside), NOW).unwrap();
        assert_eq!(e.router.minutes, 1);
        // Zero-length, on a minute boundary.
        let zero = f.incident(t + MIN, Some(t + MIN));
        let e = incident_evidence(&f.conn, "n", incident_row_of(&f, zero), NOW).unwrap();
        assert_eq!(e.router.minutes, 1);
    }

    #[tokio::test]
    async fn another_networks_rollups_do_not_reach_the_figures() {
        let f = fixture();
        f.conn
            .execute(
                "INSERT INTO networks VALUES ('m', 'Other', 'home', ?1, ?1)",
                [NOW - 40 * 24 * HOUR],
            )
            .unwrap();
        let t = NOW - HOUR;
        for kind in ["router", "internet", "dns"] {
            f.conn
                .execute(
                    "INSERT INTO rollup_1m VALUES ('m',?1,?2,12,12,900.0,900.0,900.0)",
                    params![kind, t],
                )
                .unwrap();
        }
        let id = f.incident(t, Some(t + MIN));
        let e = incident_evidence(&f.conn, "n", incident_row_of(&f, id), NOW).unwrap();
        for fig in [&e.router, &e.internet, &e.dns] {
            assert_eq!((fig.minutes, fig.peak_p95_ms), (0, None));
        }
        assert_eq!(e.internet_worst_minute_loss, None);
    }

    #[test]
    fn an_unreadable_verdict_is_none_and_the_incident_is_left_out_as_no_verdict() {
        let f = fixture();
        let t = NOW - HOUR;
        let id = f.incident(t, Some(t + MIN));
        // Read under another network's id: no verdict of record can be had.
        let e = incident_evidence(&f.conn, "other", incident_row_of(&f, id), NOW).unwrap();
        assert!(e.verdict.is_none());
        assert_eq!(
            crate::report::exclusion(&e, &Thresholds::default()),
            Some(Exclusion::NoVerdict)
        );
    }

    #[tokio::test]
    async fn an_ongoing_incident_is_counted_as_left_out() {
        let f = fixture();
        f.incident(NOW - 10 * MIN, None);
        let r = f
            .pool
            .isp_report("n", req(ReportPeriod::Days7), None, NOW)
            .await
            .unwrap();
        assert!(r.incidents.is_empty());
        assert_eq!(r.left_out.len(), 1);
        assert_eq!(r.left_out[0].reason, Exclusion::Ongoing);
    }

    #[test]
    fn figures_come_from_one_kind_and_never_from_the_isp_hop() {
        let f = fixture();
        let t = NOW - HOUR;
        // Router 24 probes, 3 lost; internet 36, 9 lost. The ISP hop drops
        // everything and is slow; DNS has only an empty minute.
        f.rollup("router", t, 12, 1, 4.0);
        f.rollup("router", t + MIN, 12, 2, 9.0);
        f.rollup("internet", t, 12, 3, 50.0);
        f.rollup("internet", t + MIN, 12, 3, 70.0);
        f.rollup("internet", t + 2 * MIN, 12, 3, 60.0);
        f.rollup("isp", t, 12, 12, 900.0);
        f.rollup("dns", t, 0, 0, 0.0);
        let id = f.incident(t, Some(t + 3 * MIN));
        let i = incident_row_of(&f, id);
        let e = incident_evidence(&f.conn, "n", i, NOW).unwrap();
        assert_eq!(e.router.loss_pct, 12.5);
        assert_eq!(e.router.peak_p95_ms, Some(9.0));
        assert_eq!(e.router.minutes, 2);
        assert_eq!(e.internet.loss_pct, 25.0);
        assert_eq!(e.internet.peak_p95_ms, Some(70.0));
        assert_eq!(e.internet.minutes, 3);
        assert_eq!(e.internet_worst_minute_loss, Some(0.25));
        // Nothing measured: zeros, no p95, no NaN.
        assert_eq!(
            e.dns,
            LayerFigures {
                loss_pct: 0.0,
                peak_p95_ms: None,
                minutes: 0
            }
        );
        assert!(!e.dns.loss_pct.is_nan());
    }

    #[test]
    fn worst_minute_loss_is_the_internet_target_alone() {
        let f = fixture();
        let t = NOW - HOUR;
        f.rollup("router", t, 12, 12, 0.0);
        f.rollup("isp", t, 12, 12, 0.0);
        f.rollup("dns", t, 12, 12, 0.0);
        f.rollup("internet", t, 12, 1, 20.0);
        let id = f.incident(t, Some(t + MIN));
        let e = incident_evidence(&f.conn, "n", incident_row_of(&f, id), NOW).unwrap();
        assert_eq!(e.internet_worst_minute_loss, Some(1.0 / 12.0));
        // No internet rows at all.
        let id = f.incident(t + 10 * HOUR, Some(t + 10 * HOUR + MIN));
        let e = incident_evidence(&f.conn, "n", incident_row_of(&f, id), NOW).unwrap();
        assert_eq!(e.internet_worst_minute_loss, None);
        assert_eq!(e.internet.minutes, 0);
    }

    fn incident_row_of(f: &Fixture, id: i64) -> IncidentRow {
        f.conn
            .query_row(
                &format!("SELECT {INCIDENT_COLS} FROM incidents WHERE id = ?1"),
                [id],
                incident_row,
            )
            .unwrap()
    }

    #[tokio::test]
    async fn unknown_network_is_not_found() {
        let f = fixture();
        assert!(matches!(
            f.pool
                .isp_report("nope", req(ReportPeriod::Days7), None, NOW)
                .await,
            Err(StoreError::NotFound)
        ));
    }
}
