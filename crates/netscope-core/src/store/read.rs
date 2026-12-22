//! Read-only queries for the UI: a small connection pool and the Overview
//! screen's data.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

use crate::diagnose::{Confidence, Culprit};
use crate::history::{nearest_rank, sorted};
use crate::model::{Layer, LayerState, Profile, Range, Sample, SampleKind};
use crate::net::isp::RouteTrace;

use super::diag_read::{self, Diagnosis};
use super::{parse_profile, StoreError};

/// Buckets in an Overview sparkline and in a diagnosis chart.
pub(super) const BUCKETS: usize = 24;
/// The monitor writes `monitor_state` every tick; older than this means there
/// is no recent reading (store failing, monitor in backoff, or just woken).
const FRESH_MS: i64 = 15_000;
const RECENT_INCIDENTS: i64 = 10;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Ms,
    Dbm,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct LayerRow {
    pub layer: Layer,
    /// `None`: no recent reading, so no current state to show.
    pub state: Option<LayerState>,
    pub now: Option<f64>,
    pub unit: Unit,
    pub spark: Vec<Option<f64>>,
    pub p95: Option<f64>,
    pub loss_pct: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct IncidentRow {
    pub id: i64,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
    pub worst: SampleKind,
    pub peak_loss_pct: f64,
    pub peak_rtt_ms: f64,
    pub notes: Option<String>,
    /// Stored by the writer when the incident closes; `NULL` while open.
    pub culprit: Option<Culprit>,
    pub confidence: Option<Confidence>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct Overview {
    pub network_id: String,
    pub label: String,
    pub profile: Profile,
    pub layers: Vec<LayerRow>,
    pub open_incident: Option<IncidentRow>,
    /// The 10 newest closed incidents, newest first.
    pub recent: Vec<IncidentRow>,
}

struct Inner {
    conns: [Mutex<Connection>; 2],
}

impl Inner {
    /// Tries each connection in turn, then waits on the first.
    fn conn(&self) -> MutexGuard<'_, Connection> {
        for m in &self.conns {
            match m.try_lock() {
                Ok(g) => return g,
                Err(TryLockError::Poisoned(p)) => return p.into_inner(),
                Err(TryLockError::WouldBlock) => {}
            }
        }
        self.conns[0].lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Two read-only connections; every query runs on `spawn_blocking`.
#[derive(Clone)]
pub struct ReadPool {
    inner: Arc<Inner>,
}

fn open_ro(path: &Path) -> Result<Connection, StoreError> {
    let c = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    c.busy_timeout(Duration::from_secs(5))?;
    // 512 KiB of page cache instead of SQLite's 2 MB: the week and report
    // reads would otherwise fill both caches and keep them full all day. The
    // writer keeps the default for its roll-ups and prunes.
    c.pragma_update(None, "cache_size", READ_CACHE_KIB)?;
    Ok(c)
}

/// Page cache per read connection; negative means KiB to SQLite.
const READ_CACHE_KIB: i64 = -512;

impl ReadPool {
    /// The database must already exist (the writer creates it).
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Ok(Self {
            inner: Arc::new(Inner {
                conns: [Mutex::new(open_ro(path)?), Mutex::new(open_ro(path)?)],
            }),
        })
    }

    pub(super) async fn run<T, F>(&self, f: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || f(&inner.conn()))
            .await
            .map_err(|e| StoreError::Io(std::io::Error::other(e.to_string())))?
    }

    pub async fn overview(
        &self,
        network_id: &str,
        range: Range,
        now_ms: i64,
    ) -> Result<Overview, StoreError> {
        let id = network_id.to_string();
        self.run(move |c| overview_sync(c, &id, range, now_ms))
            .await
    }

    /// `(label, profile)`; `None` when unknown or unreadable.
    pub async fn network(&self, id: &str) -> Option<(String, Profile)> {
        let id = id.to_string();
        let r = self
            .run(move |c| {
                Ok(c.query_row(
                    "SELECT label, profile FROM networks WHERE network_id = ?1",
                    [&id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            parse_profile(&r.get::<_, String>(1)?),
                        ))
                    },
                )
                .optional()?)
            })
            .await;
        match r {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "network read failed");
                None
            }
        }
    }

    /// Rebuilds the incident's verdict from its evidence (raw samples while
    /// they exist, else roll-ups), with the chart and route trace.
    /// `NotFound` for an unknown id or another network's incident.
    pub async fn incident_diagnosis(
        &self,
        network_id: &str,
        incident_id: i64,
    ) -> Result<Diagnosis, StoreError> {
        let id = network_id.to_string();
        let now = chrono::Utc::now().timestamp_millis();
        self.run(move |c| diag_read::incident_diagnosis_sync(c, &id, incident_id, now))
            .await
    }

    /// Newest first, the open incident included.
    pub async fn recent_incidents(&self, network_id: &str, limit: u32) -> Vec<IncidentRow> {
        let id = network_id.to_string();
        let r = self
            .run(move |c| Ok(diag_read::recent_incidents_sync(c, &id, limit)?))
            .await;
        r.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "recent incidents read failed");
            Vec::new()
        })
    }

    /// The saved trace the right-now test starts from: the newest one with a
    /// provider hop, else the newest one.
    pub async fn known_trace(&self, network_id: &str) -> Option<RouteTrace> {
        let id = network_id.to_string();
        let r = self
            .run(move |c| Ok(diag_read::known_trace_sync(c, &id)?))
            .await;
        r.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "trace read failed");
            None
        })
    }

    /// Highest throughput in the 7 days up to `to_ms`.
    pub async fn peak_throughput_7d(&self, network_id: &str, to_ms: i64) -> Option<f64> {
        let id = network_id.to_string();
        let r = self
            .run(move |c| Ok(diag_read::peak_throughput_7d(c, &id, to_ms)?))
            .await;
        r.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "peak throughput read failed");
            None
        })
    }

    /// The samples in `[to_ms - span_ms, to_ms]`, with `network_id` left empty
    /// (it is the one asked for).
    pub async fn recent_window(&self, network_id: &str, to_ms: i64, span_ms: i64) -> Vec<Sample> {
        let id = network_id.to_string();
        let r = self
            .run(move |c| Ok(diag_read::recent_window_sync(c, &id, to_ms, span_ms)?))
            .await;
        r.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "recent window read failed");
            Vec::new()
        })
    }

    pub async fn settings(&self) -> HashMap<String, String> {
        let r = self
            .run(|c| {
                let mut st = c.prepare("SELECT key, value FROM settings")?;
                let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                Ok(rows.collect::<Result<HashMap<String, String>, _>>()?)
            })
            .await;
        r.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "settings read failed");
            HashMap::new()
        })
    }
}

const LAYERS: [Layer; 6] = [
    Layer::Pc,
    Layer::Wifi,
    Layer::Router,
    Layer::Dns,
    Layer::Isp,
    Layer::Internet,
];

fn kind_of(layer: Layer) -> Option<SampleKind> {
    match layer {
        Layer::Pc => None,
        Layer::Wifi => Some(SampleKind::WifiRssi),
        Layer::Router => Some(SampleKind::Router),
        Layer::Dns => Some(SampleKind::Dns),
        Layer::Isp => Some(SampleKind::Isp),
        Layer::Internet => Some(SampleKind::Internet),
    }
}

pub(super) fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// Which of the `BUCKETS` equal buckets of `width` from `from` holds `ts`;
/// out-of-range times clamp to the first or last.
pub(super) fn bucket(ts: i64, from: i64, width: i64) -> usize {
    (((ts - from) / width).max(0) as usize).min(BUCKETS - 1)
}

struct Stats {
    spark: Vec<Option<f64>>,
    p95: Option<f64>,
    loss_pct: f64,
    /// Whether the source held any rows for the range.
    has_data: bool,
}

/// H1: raw samples.
fn raw_stats(
    c: &Connection,
    id: &str,
    kind: SampleKind,
    from: i64,
    now: i64,
    width: i64,
) -> rusqlite::Result<Stats> {
    let mut st = c.prepare_cached(
        "SELECT ts_ms, value, ok FROM samples \
         WHERE network_id = ?1 AND kind = ?2 AND ts_ms >= ?3 AND ts_ms <= ?4",
    )?;
    let mut rows = st.query(params![id, kind.as_str(), from, now])?;
    let mut buckets: Vec<Vec<f64>> = vec![Vec::new(); BUCKETS];
    let (mut n, mut lost) = (0usize, 0usize);
    let mut all = Vec::new();
    while let Some(r) = rows.next()? {
        let ts: i64 = r.get(0)?;
        let value: Option<f64> = r.get(1)?;
        let ok: i64 = r.get(2)?;
        n += 1;
        match (ok, value) {
            (1, Some(v)) => {
                buckets[bucket(ts, from, width)].push(v);
                all.push(v);
            }
            _ => lost += 1,
        }
    }
    Ok(Stats {
        spark: buckets.iter().map(|b| mean(b)).collect(),
        p95: nearest_rank(&sorted(all), 95),
        loss_pct: if n == 0 {
            0.0
        } else {
            lost as f64 / n as f64 * 100.0
        },
        has_data: n > 0,
    })
}

/// H24 and D7: minute rollups.
fn rollup_stats(
    c: &Connection,
    id: &str,
    kind: SampleKind,
    from: i64,
    now: i64,
    width: i64,
) -> rusqlite::Result<Stats> {
    let mut st = c.prepare_cached(
        "SELECT minute_ms, n, lost, p50, p95 FROM rollup_1m \
         WHERE network_id = ?1 AND kind = ?2 AND minute_ms >= ?3 AND minute_ms <= ?4",
    )?;
    let mut rows = st.query(params![id, kind.as_str(), from, now])?;
    let mut buckets: Vec<Vec<f64>> = vec![Vec::new(); BUCKETS];
    let (mut n, mut lost) = (0i64, 0i64);
    let mut p95s = Vec::new();
    let mut any = false;
    while let Some(r) = rows.next()? {
        any = true;
        let minute: i64 = r.get(0)?;
        n += r.get::<_, i64>(1)?;
        lost += r.get::<_, i64>(2)?;
        if let Some(p50) = r.get::<_, Option<f64>>(3)? {
            buckets[bucket(minute, from, width)].push(p50);
        }
        if let Some(p95) = r.get::<_, Option<f64>>(4)? {
            p95s.push(p95);
        }
    }
    Ok(Stats {
        spark: buckets.iter().map(|b| mean(b)).collect(),
        p95: nearest_rank(&sorted(p95s), 95),
        loss_pct: if n == 0 {
            0.0
        } else {
            lost as f64 / n as f64 * 100.0
        },
        has_data: any,
    })
}

/// The most recent raw sample in the window; `None` for none or a timeout.
fn latest(
    c: &Connection,
    id: &str,
    kind: SampleKind,
    from: i64,
    now: i64,
) -> rusqlite::Result<Option<f64>> {
    let row: Option<(Option<f64>, i64)> = c
        .prepare_cached(
            "SELECT value, ok FROM samples \
             WHERE network_id = ?1 AND kind = ?2 AND ts_ms >= ?3 AND ts_ms <= ?4 \
             ORDER BY ts_ms DESC LIMIT 1",
        )?
        .query_row(params![id, kind.as_str(), from, now], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    Ok(match row {
        Some((v, 1)) => v,
        _ => None,
    })
}

pub(super) fn incident_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<IncidentRow> {
    let worst: String = r.get(3)?;
    Ok(IncidentRow {
        id: r.get(0)?,
        start_ms: r.get(1)?,
        end_ms: r.get(2)?,
        worst: SampleKind::parse(&worst).unwrap_or(SampleKind::Router),
        peak_loss_pct: r.get(4)?,
        peak_rtt_ms: r.get(5)?,
        notes: r.get(6)?,
        culprit: r
            .get::<_, Option<String>>(7)?
            .and_then(|c| Culprit::parse(&c)),
        confidence: r.get::<_, Option<f64>>(8)?.map(Confidence::from_f64),
    })
}

pub(super) const INCIDENT_COLS: &str =
    "id, start_ms, end_ms, worst_kind, peak_loss_pct, peak_rtt_ms, notes, culprit, confidence";

fn overview_sync(
    c: &Connection,
    id: &str,
    range: Range,
    now_ms: i64,
) -> Result<Overview, StoreError> {
    let (label, profile): (String, String) = c
        .query_row(
            "SELECT label, profile FROM networks WHERE network_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    let state_row: Option<(i64, String)> = c
        .query_row(
            "SELECT updated_at_ms, states_json FROM monitor_state WHERE network_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let states: BTreeMap<String, LayerState> = state_row
        .as_ref()
        .and_then(|(_, j)| serde_json::from_str(j).ok())
        .unwrap_or_default();
    let fresh = matches!(&state_row, Some((at, _)) if now_ms - at <= FRESH_MS);
    // The PC row is "this PC is monitoring", which a fresh reading proves.
    let pc_state = fresh.then_some(LayerState::Ok);

    let dur = range.duration_ms();
    let from = now_ms - dur;
    let width = dur / BUCKETS as i64;
    let mut layers = Vec::with_capacity(LAYERS.len());
    for layer in LAYERS {
        let Some(kind) = kind_of(layer) else {
            layers.push(LayerRow {
                layer,
                state: pc_state,
                now: None,
                unit: Unit::Ms,
                spark: vec![None; BUCKETS],
                p95: None,
                loss_pct: 0.0,
            });
            continue;
        };
        let stats = match range {
            Range::H1 => raw_stats(c, id, kind, from, now_ms, width)?,
            Range::H24 | Range::D7 => rollup_stats(c, id, kind, from, now_ms, width)?,
        };
        let state = if layer == Layer::Wifi && !stats.has_data {
            Some(LayerState::NotUsed)
        } else if fresh {
            Some(states.get(kind.as_str()).copied().unwrap_or(LayerState::Ok))
        } else {
            None
        };
        layers.push(LayerRow {
            layer,
            state,
            now: latest(c, id, kind, from, now_ms)?,
            unit: if layer == Layer::Wifi {
                Unit::Dbm
            } else {
                Unit::Ms
            },
            spark: stats.spark,
            p95: stats.p95,
            loss_pct: stats.loss_pct,
        });
    }

    let open_incident = c
        .query_row(
            &format!(
                "SELECT {INCIDENT_COLS} FROM incidents WHERE network_id = ?1 AND end_ms IS NULL \
                 ORDER BY start_ms DESC, id DESC LIMIT 1"
            ),
            [id],
            incident_row,
        )
        .optional()?;
    let recent = c
        .prepare(&format!(
            "SELECT {INCIDENT_COLS} FROM incidents WHERE network_id = ?1 AND end_ms IS NOT NULL \
             ORDER BY start_ms DESC, id DESC LIMIT ?2"
        ))?
        .query_map(params![id, RECENT_INCIDENTS], incident_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Overview {
        network_id: id.to_string(),
        label,
        profile: parse_profile(&profile),
        layers,
        open_incident,
        recent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Layer, LayerState, Profile, Range, SampleKind};
    use crate::store::{open_store, rollup_minute};
    use rusqlite::{params, Connection};

    const NOW: i64 = 1_700_000_000_000;

    struct Db {
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
        c: Connection,
    }

    fn db() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        drop(w);
        let c = Connection::open(&path).unwrap();
        c.execute("INSERT INTO networks VALUES ('n','Home','home',0,0)", [])
            .unwrap();
        c.execute(
            "INSERT INTO monitor_state VALUES ('n', ?1, '{\"router\":\"Slow\"}')",
            [NOW - 2000],
        )
        .unwrap();
        Db { _dir: dir, path, c }
    }

    fn put(c: &Connection, kind: &str, ts: i64, v: Option<f64>) {
        c.execute(
            "INSERT INTO samples VALUES ('n', ?1, ?2, ?3, ?4)",
            params![kind, ts, v, v.is_some() as i64],
        )
        .unwrap();
    }

    /// One hour of 5 s samples ending just before NOW. Router value = index.
    fn seed_hour(c: &Connection, wifi: bool) {
        for i in 0..720i64 {
            let ts = NOW - 3_600_000 + i * 5000;
            put(c, "router", ts, Some(i as f64));
            put(c, "isp", ts, Some(12.0));
            put(c, "internet", ts, Some(19.0));
            put(c, "dns", ts, Some(12.0));
            if wifi {
                put(c, "wifi_rssi", ts, Some(-60.0));
            }
        }
    }

    #[test]
    fn read_connections_use_a_small_page_cache() {
        let d = db();
        let pool = ReadPool::open(&d.path).unwrap();
        for m in &pool.inner.conns {
            let size: i64 = m
                .lock()
                .unwrap()
                .query_row("PRAGMA cache_size", [], |r| r.get(0))
                .unwrap();
            assert_eq!(size, -512);
        }
        // Only the pool's connections: another one on the file keeps the default.
        let other: i64 =
            d.c.query_row("PRAGMA cache_size", [], |r| r.get(0))
                .unwrap();
        assert_ne!(other, -512);
    }

    #[tokio::test]
    async fn overview_h1_has_six_layers_and_24_buckets() {
        let d = db();
        seed_hour(&d.c, true);
        let pool = ReadPool::open(&d.path).unwrap();
        let o = pool.overview("n", Range::H1, NOW).await.unwrap();
        assert_eq!((o.label.as_str(), o.profile), ("Home", Profile::Home));
        let order: Vec<Layer> = o.layers.iter().map(|l| l.layer).collect();
        assert_eq!(
            order,
            [
                Layer::Pc,
                Layer::Wifi,
                Layer::Router,
                Layer::Dns,
                Layer::Isp,
                Layer::Internet
            ]
        );
        for l in &o.layers {
            assert_eq!(l.spark.len(), 24);
        }
        let pc = &o.layers[0];
        assert_eq!(pc.state, Some(LayerState::Ok));
        assert!(pc.now.is_none() && pc.spark.iter().all(|s| s.is_none()));
        let router = &o.layers[2];
        assert_eq!(router.now, Some(719.0));
        assert_eq!(router.state, Some(LayerState::Slow));
        assert_eq!(router.unit, Unit::Ms);
        assert_eq!(router.loss_pct, 0.0);
        // 720 values 0..=719: nearest-rank p95 = rank 684 -> 683.
        assert_eq!(router.p95, Some(683.0));
        // First bucket holds samples 0..30: mean 14.5.
        assert_eq!(router.spark[0], Some(14.5));
        let wifi = &o.layers[1];
        assert_eq!((wifi.unit, wifi.now), (Unit::Dbm, Some(-60.0)));
        assert_eq!(wifi.state, Some(LayerState::Ok));
        assert_eq!(o.layers[3].state, Some(LayerState::Ok)); // dns: not in states_json
    }

    #[tokio::test]
    async fn overview_marks_wifi_not_used_on_ethernet() {
        let d = db();
        seed_hour(&d.c, false);
        let pool = ReadPool::open(&d.path).unwrap();
        let o = pool.overview("n", Range::H1, NOW).await.unwrap();
        let wifi = &o.layers[1];
        assert_eq!(wifi.state, Some(LayerState::NotUsed));
        assert_eq!(wifi.now, None);
        assert!(wifi.spark.iter().all(|s| s.is_none()));
    }

    #[tokio::test]
    async fn overview_lists_open_and_recent_incidents() {
        let d = db();
        for i in 0..12i64 {
            d.c.execute(
                "INSERT INTO incidents(network_id,start_ms,end_ms,worst_kind) VALUES ('n',?1,?2,'dns')",
                [i * 1000, i * 1000 + 500],
            )
            .unwrap();
        }
        d.c.execute(
            "INSERT INTO incidents(network_id,start_ms,worst_kind,peak_rtt_ms) VALUES ('n',99000,'isp',250)",
            [],
        )
        .unwrap();
        let pool = ReadPool::open(&d.path).unwrap();
        let o = pool.overview("n", Range::H1, NOW).await.unwrap();
        let open = o.open_incident.unwrap();
        assert_eq!(
            (open.start_ms, open.end_ms, open.worst, open.peak_rtt_ms),
            (99000, None, SampleKind::Isp, 250.0)
        );
        assert_eq!(o.recent.len(), 10);
        assert_eq!(o.recent[0].start_ms, 11_000);
        assert_eq!(o.recent[9].start_ms, 2_000);
    }

    #[tokio::test]
    async fn overview_unknown_network_is_not_found() {
        let d = db();
        let pool = ReadPool::open(&d.path).unwrap();
        let err = pool.overview("nope", Range::H1, NOW).await.unwrap_err();
        assert!(matches!(err, crate::store::StoreError::NotFound));
    }

    #[tokio::test]
    async fn stale_monitor_state_means_no_recent_reading_not_down() {
        // monitor_state is 62 s old: the store failed, the monitor is in
        // backoff, or the window opened on wake. No layer is Down or
        // Healthy; each simply has no recent reading.
        let d = db();
        seed_hour(&d.c, true);
        let pool = ReadPool::open(&d.path).unwrap();
        let o = pool.overview("n", Range::H1, NOW + 60_000).await.unwrap();
        for l in &o.layers {
            assert_eq!(l.state, None, "{:?}", l.layer);
        }
        // Values from the range are still shown.
        assert_eq!(o.layers[2].now, Some(719.0));
        // A layer with no data in the range stays "not used".
        let d = db();
        put(&d.c, "router", NOW - 5000, Some(3.0));
        let pool = ReadPool::open(&d.path).unwrap();
        let o = pool.overview("n", Range::H1, NOW + 60_000).await.unwrap();
        assert_eq!(o.layers[1].state, Some(LayerState::NotUsed));
    }

    #[tokio::test]
    async fn overview_h24_uses_rollups() {
        let d = db();
        seed_hour(&d.c, true);
        // A timeout in the first minute of the hour.
        put(&d.c, "router", NOW - 3_600_000 + 2500, None);
        let start = NOW - 3_600_000;
        let start = crate::store::rollup::floor_minute(start);
        for m in 0..62 {
            rollup_minute(&d.c, start + m * 60_000).unwrap();
        }
        let pool = ReadPool::open(&d.path).unwrap();
        let o = pool.overview("n", Range::H24, NOW).await.unwrap();
        let router = &o.layers[2];
        assert_eq!(router.now, Some(719.0));
        // 721 samples, 1 lost.
        assert!((router.loss_pct - 100.0 / 721.0).abs() < 1e-9);
        assert!(router.p95.is_some());
        let filled = router.spark.iter().filter(|s| s.is_some()).count();
        assert!(
            (1..=2).contains(&filled),
            "the hour spans one or two 1-h buckets"
        );
        assert_eq!(o.layers[1].state, Some(LayerState::Ok));
    }

    #[tokio::test]
    async fn network_and_settings_reads() {
        let d = db();
        d.c.execute("INSERT INTO settings VALUES ('k','v')", [])
            .unwrap();
        let pool = ReadPool::open(&d.path).unwrap();
        assert_eq!(
            pool.network("n").await,
            Some(("Home".to_string(), Profile::Home))
        );
        assert_eq!(pool.network("x").await, None);
        assert_eq!(
            pool.settings().await.get("k").map(String::as_str),
            Some("v")
        );
    }
}
