//! The Monitor screen's read: a week of hour cells, the week's incidents and
//! latency by time of day. Read-only.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::diagnose::{Confidence, Culprit};
use crate::history::{
    band_p95, grid_states, hour_profile, is_outage, CellState, HourPoint, Span, DAYTIME, EVENING,
};

use super::diag_read::incident_verdict_sync;
use super::read::{incident_row, IncidentRow, ReadPool, INCIDENT_COLS};
use super::rollup::{floor_minute, HOUR_MS, WEEK_MS};
use super::StoreError;

const WEEK_HOURS: usize = 168;
const MAX_EVENTS: usize = 100;

/// The roll-up rows that measured something: router, internet or DNS minutes
/// with at least one probe. The ISP hop never counts: a hop that drops probes
/// aimed at it says nothing about the connection.
macro_rules! measured_rows {
    () => {
        "kind IN ('router', 'internet', 'dns') AND n > 0"
    };
}
pub(super) use measured_rows;

/// Recorded minutes per hour of the week.
const RECORDED_MINUTES_SQL: &str = concat!(
    "SELECT (minute_ms - ?2) / 3600000, COUNT(DISTINCT minute_ms) \
     FROM rollup_1m WHERE network_id = ?1 AND ",
    measured_rows!(),
    " AND minute_ms >= ?2 AND minute_ms < ?3 GROUP BY 1"
);
/// Worst `lost / n` per minute in `[?2, ?3)`.
const MINUTE_LOSS_SQL: &str = concat!(
    "SELECT minute_ms, MAX(CAST(lost AS REAL) / n) FROM rollup_1m \
     WHERE network_id = ?1 AND ",
    measured_rows!(),
    " AND minute_ms >= ?2 AND minute_ms < ?3 GROUP BY minute_ms ORDER BY minute_ms"
);
const INTERNET_P95_SQL: &str = "SELECT minute_ms, p95 FROM rollup_1m \
     WHERE network_id = ?1 AND kind = 'internet' AND p95 IS NOT NULL \
     AND minute_ms >= ?2 AND minute_ms < ?3 ORDER BY minute_ms";

/// `(minute_ms, p95)` of the internet target's minutes in `[from_ms, to_ms)`,
/// oldest first.
pub(super) fn internet_p95s(
    c: &Connection,
    network_id: &str,
    from_ms: i64,
    to_ms: i64,
) -> rusqlite::Result<Vec<(i64, f64)>> {
    c.prepare_cached(INTERNET_P95_SQL)?
        .query_map(params![network_id, from_ms, to_ms], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect()
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WeekCell {
    pub state: CellState,
    /// Distinct recorded minutes in this hour.
    pub minutes: u32,
    /// The newest overlapping outage, else the newest overlapping incident.
    pub incident_id: Option<i64>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WeekEvent {
    pub incident: IncidentRow,
    pub outage: bool,
    /// From the verdict of record; `None` when it cannot be read.
    pub culprit: Option<Culprit>,
    pub confidence: Option<Confidence>,
    pub headline: Option<String>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MonitorWeek {
    pub network_id: String,
    pub from_ms: i64,
    pub recording_since_ms: Option<i64>,
    /// 168 hour cells from `from_ms`.
    pub cells: Vec<WeekCell>,
    /// Newest first, at most 100.
    pub events: Vec<WeekEvent>,
    /// 24 local hours.
    pub hours: Vec<HourPoint>,
    pub evening_p95_ms: Option<f64>,
    pub daytime_p95_ms: Option<f64>,
}

/// Where an incident's window ends: an open one at `now_ms`, a zero-length one
/// at its start. See `incident_minute_span` for the minutes it covers.
pub(super) fn incident_end_ms(i: &IncidentRow, now_ms: i64) -> i64 {
    i.end_ms.unwrap_or(now_ms).max(i.start_ms)
}

/// The roll-up minutes of a window from `start_ms` to `end_ms`, as
/// `minute_ms` in `[from, to)`: from the start of the minute it began in (an
/// incident's start is a 5 s tick time, mid-minute) up to its end. A minute
/// that starts at the end lies wholly after the window and is left out; the
/// minute holding the start always counts, even for a zero-length window.
/// Diagnose's roll-up verdict, the Monitor and the report all read through
/// this, so they read the same minutes.
pub(super) fn minute_span(start_ms: i64, end_ms: i64) -> (i64, i64) {
    let from = floor_minute(start_ms);
    (from, end_ms.max(from + 1))
}

/// [`minute_span`] over an incident, ending where [`incident_end_ms`] says.
pub(super) fn incident_minute_span(i: &IncidentRow, now_ms: i64) -> (i64, i64) {
    minute_span(i.start_ms, incident_end_ms(i, now_ms))
}

fn monitor_week_sync(
    c: &Connection,
    network_id: &str,
    from_ms: i64,
    tz_offset_min: i32,
    now_ms: i64,
) -> Result<MonitorWeek, StoreError> {
    // One snapshot for every query below.
    let tx = c.unchecked_transaction()?;
    let first_seen: i64 = tx
        .query_row(
            "SELECT first_seen_ms FROM networks WHERE network_id = ?1",
            [network_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    let to_ms = from_ms + WEEK_MS;

    let mut minutes = vec![0u32; WEEK_HOURS];
    {
        let mut st = tx.prepare_cached(RECORDED_MINUTES_SQL)?;
        let rows = st.query_map(params![network_id, from_ms, to_ms], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (hour, n) = row?;
            if let Some(slot) = usize::try_from(hour).ok().and_then(|h| minutes.get_mut(h)) {
                *slot = n as u32;
            }
        }
    }

    let incidents: Vec<IncidentRow> = tx
        .prepare_cached(&format!(
            "SELECT {INCIDENT_COLS} FROM incidents WHERE network_id = ?1 \
             AND start_ms < ?3 AND (end_ms IS NULL OR end_ms > ?2) \
             ORDER BY start_ms DESC, id DESC"
        ))?
        .query_map(params![network_id, from_ms, to_ms], incident_row)?
        .collect::<rusqlite::Result<_>>()?;

    // Every incident's worst minute, from one pass over the minutes they
    // cover (newest first, like `incidents`).
    let minute_spans: Vec<(i64, i64)> = incidents
        .iter()
        .map(|i| incident_minute_span(i, now_ms))
        .collect();
    let minutes_loss: Vec<(i64, f64)> = match (
        minute_spans.iter().map(|s| s.0).min(),
        minute_spans.iter().map(|s| s.1).max(),
    ) {
        (Some(lo), Some(hi)) => tx
            .prepare_cached(MINUTE_LOSS_SQL)?
            .query_map(params![network_id, lo, hi], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?,
        _ => Vec::new(),
    };
    let spans: Vec<Span> = incidents
        .iter()
        .zip(&minute_spans)
        .map(|(i, &(from, end))| {
            let first = minutes_loss.partition_point(|&(m, _)| m < from);
            let worst = minutes_loss[first..]
                .iter()
                .take_while(|&&(m, _)| m < end)
                .map(|&(_, l)| l)
                .reduce(f64::max);
            Span {
                start_ms: i.start_ms,
                // A zero-length incident still marks the hour it happened in.
                end_ms: end.max(i.start_ms + 1),
                outage: is_outage(worst),
            }
        })
        .collect();

    let states = grid_states(from_ms, WEEK_HOURS, now_ms, &spans, &minutes);
    let cells = states
        .into_iter()
        .enumerate()
        .map(|(h, state)| {
            let start = from_ms + h as i64 * HOUR_MS;
            let end = start + HOUR_MS;
            let hits = || {
                incidents
                    .iter()
                    .zip(&spans)
                    .filter(move |(_, s)| s.overlaps(start, end))
            };
            let incident_id = hits()
                .find(|(_, s)| s.outage)
                .or_else(|| hits().next())
                .map(|(i, _)| i.id);
            WeekCell {
                state,
                minutes: minutes[h],
                incident_id,
            }
        })
        .collect();

    let events = incidents
        .iter()
        .zip(&spans)
        .take(MAX_EVENTS)
        .map(|(i, s)| {
            let record = match incident_verdict_sync(&tx, network_id, i.id, now_ms) {
                Ok(r) => Some(r),
                Err(StoreError::NotFound) => None,
                Err(e) => {
                    tracing::warn!(error = %e, incident_id = i.id, "verdict read failed");
                    None
                }
            };
            WeekEvent {
                incident: i.clone(),
                outage: s.outage,
                culprit: record.as_ref().map(|(_, _, v)| v.culprit),
                confidence: record.as_ref().map(|(_, _, v)| v.confidence),
                headline: record.map(|(_, _, v)| v.headline),
            }
        })
        .collect();

    let p95s = internet_p95s(&tx, network_id, from_ms, to_ms)?;
    let hours = hour_profile(&p95s, tz_offset_min);
    let evening_p95_ms = band_p95(&p95s, tz_offset_min, EVENING);
    let daytime_p95_ms = band_p95(&p95s, tz_offset_min, DAYTIME);
    tx.commit()?;

    Ok(MonitorWeek {
        network_id: network_id.to_string(),
        from_ms,
        recording_since_ms: Some(first_seen),
        cells,
        events,
        hours,
        evening_p95_ms,
        daytime_p95_ms,
    })
}

impl ReadPool {
    /// The Monitor screen's week: 168 hour cells from `from_ms`, the incidents
    /// that touch it and latency by local hour. `NotFound` for an unknown network.
    pub async fn monitor_week(
        &self,
        network_id: &str,
        from_ms: i64,
        tz_offset_min: i32,
        now_ms: i64,
    ) -> Result<MonitorWeek, StoreError> {
        let id = network_id.to_string();
        self.run(move |c| monitor_week_sync(c, &id, from_ms, tz_offset_min, now_ms))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::open_store;

    const FROM: i64 = 1_700_000_000_000 - 1_700_000_000_000 % HOUR_MS;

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
        let pool = ReadPool::open(&path).unwrap();
        let conn = Connection::open(&path).unwrap();
        let f = Fixture {
            _dir: dir,
            pool,
            conn,
        };
        f.network("n");
        f
    }

    impl Fixture {
        fn network(&self, id: &str) {
            self.conn
                .execute(
                    "INSERT INTO networks VALUES (?1, 'Home', 'home', ?2, ?2)",
                    params![id, FROM - HOUR_MS],
                )
                .unwrap();
        }

        fn rollup(&self, net: &str, kind: &str, minute: i64, n: i64, lost: i64, p95: f64) {
            self.conn
                .execute(
                    "INSERT INTO rollup_1m VALUES (?1,?2,?3,?4,?5,?6,?6,?6)",
                    params![net, kind, minute, n, lost, p95],
                )
                .unwrap();
        }

        fn incident(&self, net: &str, start: i64, end: Option<i64>) -> i64 {
            self.conn
                .execute(
                    "INSERT INTO incidents(network_id,start_ms,end_ms,worst_kind) \
                     VALUES (?1,?2,?3,'router')",
                    params![net, start, end],
                )
                .unwrap();
            self.conn.last_insert_rowid()
        }

        /// Healthy minutes of every layer over `[start, start + minutes)`.
        fn healthy(&self, net: &str, start: i64, minutes: i64) {
            for m in 0..minutes {
                for kind in ["router", "isp", "internet", "dns"] {
                    self.rollup(net, kind, start + m * 60_000, 12, 0, 10.0);
                }
            }
        }
    }

    fn now() -> i64 {
        FROM + 100 * HOUR_MS
    }

    #[test]
    fn minute_span_starts_at_the_minute_the_incident_began_in() {
        let row = |start_ms, end_ms| IncidentRow {
            id: 1,
            start_ms,
            end_ms,
            worst: crate::model::SampleKind::Router,
            peak_loss_pct: 0.0,
            peak_rtt_ms: 0.0,
            notes: None,
            culprit: None,
            confidence: None,
        };
        let m = 600_000;
        assert_eq!(
            incident_minute_span(&row(m + 35_000, Some(m + 90_000)), 0),
            (m, m + 90_000)
        );
        // Zero-length on a boundary: its own minute, and no other.
        assert_eq!(incident_minute_span(&row(m, Some(m)), 0), (m, m + 1));
        // Ends on a boundary: the minute starting there is left out.
        assert_eq!(
            incident_minute_span(&row(m + 5_000, Some(m + 120_000)), 0),
            (m, m + 120_000)
        );
        // Open: ends at now. Zero-length: ends at its start.
        assert_eq!(
            incident_minute_span(&row(m + 5_000, None), m + 70_000),
            (m, m + 70_000)
        );
        assert_eq!(
            incident_minute_span(&row(m + 5_000, Some(m)), 0),
            (m, m + 5_000)
        );
        // Before 1970, rem_euclid still rounds down.
        assert_eq!(
            incident_minute_span(&row(-35_000, Some(0)), 0),
            (-60_000, 0)
        );
    }

    #[tokio::test]
    async fn week_has_168_cells_24_hours_and_events_newest_first() {
        let f = fixture();
        f.healthy("n", FROM + 5 * HOUR_MS, 3);
        let a = f.incident("n", FROM + 10 * HOUR_MS, Some(FROM + 11 * HOUR_MS));
        let b = f.incident("n", FROM + 20 * HOUR_MS, Some(FROM + 21 * HOUR_MS));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert_eq!(w.cells.len(), 168);
        assert_eq!(w.hours.len(), 24);
        assert_eq!(w.network_id, "n");
        assert_eq!(w.recording_since_ms, Some(FROM - HOUR_MS));
        let ids: Vec<i64> = w.events.iter().map(|e| e.incident.id).collect();
        assert_eq!(ids, vec![b, a]);
        assert_eq!(w.cells[5].state, CellState::Normal);
        assert_eq!(w.cells[5].minutes, 3);
        assert_eq!(w.cells[0].state, CellState::NotRecorded);
        assert_eq!(w.cells[120].state, CellState::Future);
    }

    #[tokio::test]
    async fn loss_in_the_minute_the_incident_starts_in_counts_toward_an_outage() {
        let f = fixture();
        let m = FROM + 10 * HOUR_MS;
        // Starts 35 s into the minute that holds all of the loss.
        f.rollup("n", "internet", m, 12, 6, 20.0);
        f.rollup("n", "internet", m + 60_000, 12, 0, 20.0);
        f.incident("n", m + 35_000, Some(m + 120_000));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert!(w.events[0].outage);
        assert_eq!(w.cells[10].state, CellState::Outage);
    }

    #[tokio::test]
    async fn a_bad_minute_that_starts_at_the_incident_end_is_not_counted() {
        let f = fixture();
        let t = FROM + 10 * HOUR_MS;
        f.rollup("n", "internet", t, 12, 0, 20.0);
        f.rollup("n", "internet", t + 60_000, 12, 0, 20.0);
        // Wholly after the incident, which ends on this minute's first ms.
        f.rollup("n", "internet", t + 120_000, 12, 6, 20.0);
        f.incident("n", t, Some(t + 120_000));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert!(!w.events[0].outage);
        assert_eq!(w.cells[10].state, CellState::Slow);
    }

    #[tokio::test]
    async fn an_incident_inside_one_minute_counts_that_minute() {
        let f = fixture();
        let t = FROM + 10 * HOUR_MS;
        f.rollup("n", "internet", t, 12, 6, 20.0);
        f.incident("n", t + 10_000, Some(t + 40_000));
        // Zero-length, on a minute boundary.
        let u = FROM + 20 * HOUR_MS;
        f.rollup("n", "internet", u, 12, 6, 20.0);
        f.incident("n", u, Some(u));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert_eq!(w.events.len(), 2);
        assert!(w.events.iter().all(|e| e.outage));
        assert_eq!(w.cells[10].state, CellState::Outage);
        assert_eq!(w.cells[20].state, CellState::Outage);
    }

    #[tokio::test]
    async fn incident_starting_before_the_window_is_listed_once() {
        let f = fixture();
        let id = f.incident("n", FROM - 5 * HOUR_MS, Some(FROM + 2 * HOUR_MS));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert_eq!(w.events.len(), 1);
        assert_eq!(w.events[0].incident.id, id);
        assert_eq!(w.cells[0].incident_id, Some(id));
        assert_eq!(w.cells[1].incident_id, Some(id));
        assert_eq!(w.cells[2].incident_id, None);
    }

    #[tokio::test]
    async fn hop_loss_alone_never_makes_an_outage() {
        let f = fixture();
        let t = FROM + 10 * HOUR_MS;
        f.rollup("n", "isp", t, 12, 12, 0.0);
        f.rollup("n", "internet", t, 12, 0, 20.0);
        let id = f.incident("n", t, Some(t + 60_000));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert!(!w.events[0].outage);
        assert_eq!(w.cells[10].state, CellState::Slow);
        assert_eq!(w.cells[10].incident_id, Some(id));
    }

    #[tokio::test]
    async fn internet_minute_over_twenty_percent_is_an_outage() {
        let f = fixture();
        let t = FROM + 10 * HOUR_MS;
        f.rollup("n", "internet", t, 12, 3, 20.0);
        f.incident("n", t, Some(t + 60_000));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert!(w.events[0].outage);
        assert_eq!(w.cells[10].state, CellState::Outage);
    }

    #[tokio::test]
    async fn open_incident_marks_cells_up_to_now() {
        let f = fixture();
        let id = f.incident("n", FROM + 10 * HOUR_MS, None);
        let now = FROM + 13 * HOUR_MS + 30 * 60_000;
        let w = f.pool.monitor_week("n", FROM, 0, now).await.unwrap();
        assert_eq!(w.events.len(), 1);
        for (h, cell) in w.cells.iter().enumerate().take(14).skip(10) {
            assert_eq!(cell.incident_id, Some(id), "cell {h}");
        }
        assert_eq!(w.cells[14].state, CellState::Future);
        assert_eq!(w.cells[14].incident_id, None);
    }

    #[tokio::test]
    async fn week_event_headline_matches_incident_diagnosis() {
        let f = fixture();
        let t = FROM + 10 * HOUR_MS;
        for m in 0..5 {
            for kind in ["router", "isp", "internet", "dns"] {
                f.rollup("n", kind, t + m * 60_000, 12, 12, 0.0);
            }
        }
        let id = f.incident("n", t, Some(t + 300_000));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        let d = f.pool.incident_diagnosis("n", id).await.unwrap();
        let e = &w.events[0];
        assert_eq!(e.headline.as_deref(), Some(d.verdict.headline.as_str()));
        assert_eq!(e.culprit, Some(d.verdict.culprit));
        assert_eq!(e.confidence, Some(d.verdict.confidence));
    }

    #[tokio::test]
    async fn another_networks_incidents_are_not_shown() {
        let f = fixture();
        f.network("m");
        f.incident("m", FROM + 10 * HOUR_MS, Some(FROM + 11 * HOUR_MS));
        f.healthy("m", FROM + 5 * HOUR_MS, 2);
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert!(w.events.is_empty());
        assert!(w.cells.iter().all(|c| c.incident_id.is_none()));
        assert_eq!(w.cells[5].state, CellState::NotRecorded);
    }

    #[tokio::test]
    async fn an_older_outage_wins_the_cell_over_a_newer_non_outage() {
        let f = fixture();
        let t = FROM + 10 * HOUR_MS;
        f.rollup("n", "internet", t, 12, 6, 20.0);
        let outage = f.incident("n", t, Some(t + 60_000));
        let slow = f.incident("n", t + 30 * 60_000, Some(t + 40 * 60_000));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert_eq!(w.events[0].incident.id, slow);
        assert!(!w.events[0].outage);
        assert_eq!(w.cells[10].state, CellState::Outage);
        assert_eq!(w.cells[10].incident_id, Some(outage));
    }

    #[tokio::test]
    async fn a_minute_recorded_by_two_layers_counts_once() {
        let f = fixture();
        let t = FROM + 4 * HOUR_MS;
        f.rollup("n", "router", t, 12, 0, 4.0);
        f.rollup("n", "dns", t, 12, 0, 12.0);
        f.rollup("n", "isp", t + 60_000, 12, 0, 12.0);
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert_eq!(w.cells[4].minutes, 1);
    }

    #[tokio::test]
    async fn a_zero_length_incident_marks_its_cell() {
        let f = fixture();
        let t = FROM + 7 * HOUR_MS + 5 * 60_000;
        let id = f.incident("n", t, Some(t));
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert_eq!(w.cells[7].incident_id, Some(id));
        assert_eq!(w.cells[7].state, CellState::Slow);
    }

    #[tokio::test]
    async fn incidents_beyond_the_newest_hundred_still_mark_the_grid() {
        let f = fixture();
        // The oldest is an outage; 100 newer healthy blips follow it.
        let t = FROM + 2 * HOUR_MS;
        f.rollup("n", "internet", t, 12, 6, 20.0);
        let oldest = f.incident("n", t, Some(t + 60_000));
        for k in 0..100 {
            let s = FROM + 20 * HOUR_MS + k * 60_000;
            f.incident("n", s, Some(s + 30_000));
        }
        let w = f.pool.monitor_week("n", FROM, 0, now()).await.unwrap();
        assert_eq!(w.events.len(), 100);
        assert_eq!(w.cells[2].state, CellState::Outage);
        assert_eq!(w.cells[2].incident_id, Some(oldest));
    }

    #[tokio::test]
    async fn unknown_network_is_not_found() {
        let f = fixture();
        assert!(matches!(
            f.pool.monitor_week("nope", FROM, 0, now()).await,
            Err(StoreError::NotFound)
        ));
    }
}
