//! Record mode: dump the samples around a real incident to a JSON fixture,
//! and load such a fixture back as detector ticks for replay tests.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};

use crate::model::Obs;

use super::detector::Tick;

/// Lead-in and tail kept around an incident.
pub const PADDING_MS: i64 = 600_000;

#[derive(Debug)]
pub enum RecordError {
    Sqlite(rusqlite::Error),
    Io(io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecordError::Sqlite(e) => write!(f, "sqlite error: {e}"),
            RecordError::Io(e) => write!(f, "io error: {e}"),
            RecordError::Json(e) => write!(f, "json error: {e}"),
        }
    }
}

impl std::error::Error for RecordError {}

impl From<rusqlite::Error> for RecordError {
    fn from(e: rusqlite::Error) -> Self {
        RecordError::Sqlite(e)
    }
}
impl From<io::Error> for RecordError {
    fn from(e: io::Error) -> Self {
        RecordError::Io(e)
    }
}
impl From<serde_json::Error> for RecordError {
    fn from(e: serde_json::Error) -> Self {
        RecordError::Json(e)
    }
}

#[derive(Debug)]
pub enum FixtureError {
    Io(io::Error),
    /// Not JSON, or JSON of the wrong shape.
    Malformed(String),
}

impl fmt::Display for FixtureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FixtureError::Io(e) => write!(f, "io error: {e}"),
            FixtureError::Malformed(m) => write!(f, "malformed fixture: {m}"),
        }
    }
}

impl std::error::Error for FixtureError {}

impl From<io::Error> for FixtureError {
    fn from(e: io::Error) -> Self {
        FixtureError::Io(e)
    }
}

const LATENCY_KEYS: [&str; 4] = ["router", "isp", "internet", "dns"];

/// Writes `<dir>/<from_ms + 600000>.json` (the incident start) with the
/// network's samples in `[from_ms, to_ms]`, grouped by timestamp. A timeout is
/// `null`; a kind with no sample at a timestamp is omitted. Throughput is kept
/// under `throughput` so a replay can see heavy own traffic.
pub fn dump(
    conn: &Connection,
    network_id: &str,
    from_ms: i64,
    to_ms: i64,
    dir: &Path,
) -> Result<PathBuf, RecordError> {
    let mut st = conn.prepare(
        "SELECT ts_ms, kind, value, ok FROM samples \
         WHERE network_id = ?1 AND ts_ms >= ?2 AND ts_ms <= ?3 ORDER BY ts_ms",
    )?;
    let mut rows = st.query(params![network_id, from_ms, to_ms])?;
    let mut by_ts: BTreeMap<i64, Map<String, Value>> = BTreeMap::new();
    while let Some(r) = rows.next()? {
        let ts: i64 = r.get(0)?;
        let kind: String = r.get(1)?;
        let value: Option<f64> = r.get(2)?;
        let ok: i64 = r.get(3)?;
        let entry = by_ts.entry(ts).or_default();
        let v = match (ok, value) {
            (1, Some(v)) if kind == "wifi_rssi" => json!(v.round() as i32),
            (1, Some(v)) => json!(v),
            _ => Value::Null,
        };
        if LATENCY_KEYS.contains(&kind.as_str()) || kind == "wifi_rssi" || kind == "throughput" {
            entry.insert(kind, v);
        }
    }
    let ticks: Vec<Value> = by_ts
        .into_iter()
        .map(|(ts, mut m)| {
            let mut t = Map::new();
            t.insert("ts_ms".into(), json!(ts));
            t.append(&mut m);
            Value::Object(t)
        })
        .collect();
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.json", from_ms + PADDING_MS));
    let body = serde_json::to_string_pretty(&json!({ "network_id": network_id, "ticks": ticks }))?;
    fs::write(&path, body)?;
    Ok(path)
}

fn obs(t: &Map<String, Value>, key: &str) -> Result<Obs, FixtureError> {
    match t.get(key) {
        None => Ok(Obs::Missing),
        Some(Value::Null) => Ok(Obs::Timeout),
        Some(v) => v
            .as_f64()
            .map(Obs::Rtt)
            .ok_or_else(|| FixtureError::Malformed(format!("`{key}` is not a number or null"))),
    }
}

/// Reverse of [`dump`]. `null` is a timeout, an absent key is a missing
/// observation; for `wifi_rssi` both mean "no reading".
pub fn load_fixture(path: &Path) -> Result<Vec<Tick>, FixtureError> {
    let text = fs::read_to_string(path)?;
    let doc: Value =
        serde_json::from_str(&text).map_err(|e| FixtureError::Malformed(e.to_string()))?;
    let ticks = doc
        .get("ticks")
        .and_then(Value::as_array)
        .ok_or_else(|| FixtureError::Malformed("missing `ticks` array".into()))?;
    ticks
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let t = v
                .as_object()
                .ok_or_else(|| FixtureError::Malformed(format!("tick {i} is not an object")))?;
            let ts_ms = t
                .get("ts_ms")
                .and_then(Value::as_i64)
                .ok_or_else(|| FixtureError::Malformed(format!("tick {i} has no integer ts_ms")))?;
            let wifi_rssi =
                match t.get("wifi_rssi") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(v.as_i64().and_then(|n| i32::try_from(n).ok()).ok_or_else(
                        || FixtureError::Malformed(format!("tick {i}: bad wifi_rssi")),
                    )?),
                };
            Ok(Tick {
                ts_ms,
                router: obs(t, "router")?,
                isp: obs(t, "isp")?,
                internet: obs(t, "internet")?,
                dns: obs(t, "dns")?,
                wifi_rssi,
            })
        })
        .collect()
}

/// The `(ts_ms, bytes per second)` throughput readings of a dump, so a replay
/// can judge heavy own traffic. Recordings made before the key existed have
/// none.
pub fn load_throughput(path: &Path) -> Result<Vec<(i64, f64)>, FixtureError> {
    let text = fs::read_to_string(path)?;
    let doc: Value =
        serde_json::from_str(&text).map_err(|e| FixtureError::Malformed(e.to_string()))?;
    let ticks = doc
        .get("ticks")
        .and_then(Value::as_array)
        .ok_or_else(|| FixtureError::Malformed("missing `ticks` array".into()))?;
    let mut out = Vec::new();
    for (i, t) in ticks.iter().enumerate() {
        let (Some(ts), Some(v)) = (
            t.get("ts_ms").and_then(Value::as_i64),
            t.get("throughput").filter(|v| !v.is_null()),
        ) else {
            continue;
        };
        let v = v
            .as_f64()
            .ok_or_else(|| FixtureError::Malformed(format!("tick {i}: bad throughput")))?;
        out.push((ts, v));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Obs;
    use crate::model::SampleKind;
    use crate::monitor::detector::{CloseReason, Detector, DetectorEvent, Thresholds};
    use std::path::Path;

    #[test]
    fn fixture_round_trips() {
        let ticks = load_fixture(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/handmade_router_outage.json"),
        )
        .unwrap();
        assert_eq!(ticks.len(), 120);
        assert_eq!(ticks[60].router, Obs::Timeout);
        let mut d = Detector::new(Thresholds::default());
        let evs: Vec<DetectorEvent> = ticks.iter().flat_map(|t| d.observe(t)).collect();
        let opened: Vec<_> = evs
            .iter()
            .filter(|e| matches!(e, DetectorEvent::IncidentOpened { .. }))
            .collect();
        assert_eq!(opened.len(), 1);
        assert!(matches!(
            opened[0],
            DetectorEvent::IncidentOpened {
                worst: SampleKind::Router,
                ..
            }
        ));
        let closed: Vec<_> = evs
            .iter()
            .filter(|e| matches!(e, DetectorEvent::IncidentClosed { .. }))
            .collect();
        assert_eq!(closed.len(), 1);
        assert!(matches!(
            closed[0],
            DetectorEvent::IncidentClosed {
                reason: CloseReason::Recovered,
                ..
            }
        ));
    }

    #[test]
    fn dump_groups_by_ts_and_loads_back() {
        let dir = tempfile::tempdir().unwrap();
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE samples(network_id TEXT, kind TEXT, ts_ms INTEGER, value REAL, ok INTEGER);
             INSERT INTO samples VALUES ('n','router',1000,4.5,1);
             INSERT INTO samples VALUES ('n','isp',1000,NULL,0);
             INSERT INTO samples VALUES ('n','wifi_rssi',1000,-61,1);
             INSERT INTO samples VALUES ('n','router',2000,5.0,1);
             INSERT INTO samples VALUES ('n','router',9999999,5.0,1);
             INSERT INTO samples VALUES ('other','router',1000,7.0,1);",
        )
        .unwrap();
        let out = dir.path().join("fx");
        let p = dump(&c, "n", 0, 5000, &out).unwrap();
        assert_eq!(p, out.join("600000.json"));
        let t = load_fixture(&p).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].ts_ms, 1000);
        assert_eq!(t[0].router, Obs::Rtt(4.5));
        assert_eq!(t[0].isp, Obs::Timeout);
        assert_eq!(t[0].dns, Obs::Missing);
        assert_eq!(t[0].wifi_rssi, Some(-61));
        assert_eq!(t[1].router, Obs::Rtt(5.0));
        assert_eq!(t[1].isp, Obs::Missing);
        assert_eq!(t[1].wifi_rssi, None);
    }

    #[test]
    fn dump_keeps_throughput_and_old_dumps_have_none() {
        // Minor 3: heavy own traffic must replay.
        let dir = tempfile::tempdir().unwrap();
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE samples(network_id TEXT, kind TEXT, ts_ms INTEGER, value REAL, ok INTEGER);
             INSERT INTO samples VALUES ('n','router',1000,4.5,1);
             INSERT INTO samples VALUES ('n','throughput',1000,9000000.0,1);
             INSERT INTO samples VALUES ('n','router',2000,5.0,1);",
        )
        .unwrap();
        let p = dump(&c, "n", 0, 5000, dir.path()).unwrap();
        assert_eq!(load_throughput(&p).unwrap(), vec![(1000, 9e6)]);
        assert_eq!(load_fixture(&p).unwrap().len(), 2);
        let old = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/handmade_router_outage.json");
        assert!(load_throughput(&old).unwrap().is_empty());
    }

    #[test]
    fn dump_file_is_named_after_incident_start() {
        let dir = tempfile::tempdir().unwrap();
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE samples(network_id TEXT, kind TEXT, ts_ms INTEGER, value REAL, ok INTEGER);",
        )
        .unwrap();
        let p = dump(&c, "n", 400_000, 900_000, dir.path()).unwrap();
        assert_eq!(p.file_name().unwrap(), "1000000.json");
    }

    #[test]
    fn malformed_fixtures_are_errors_not_panics() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        assert!(load_fixture(&dir.path().join("missing.json")).is_err());
        assert!(load_fixture(&write("a.json", "not json")).is_err());
        assert!(load_fixture(&write("b.json", r#"{"network_id":"x"}"#)).is_err());
        assert!(load_fixture(&write("c.json", r#"{"ticks":[{"router":1.0}]}"#)).is_err());
        assert!(load_fixture(&write("d.json", r#"{"ticks":[{"ts_ms":1,"router":"x"}]}"#)).is_err());
    }
}
