//! Minute rollups and retention pruning. Both run on the writer thread's
//! connection.

use rusqlite::{params, Connection};

pub(crate) const DAY_MS: i64 = 86_400_000;
pub(crate) const MINUTE_MS: i64 = 60_000;
pub(crate) const SAMPLE_RETENTION_MS: i64 = 7 * DAY_MS;
const ROLLUP_RETENTION_MS: i64 = 90 * DAY_MS;
pub(crate) const PRUNE_BATCH: usize = 10_000;

/// The start of the minute holding `ts_ms`.
pub(crate) fn floor_minute(ts_ms: i64) -> i64 {
    ts_ms - ts_ms.rem_euclid(MINUTE_MS)
}

/// `v` in ascending order (total order, so NaN sorts last).
pub(crate) fn sorted(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(|a, b| a.total_cmp(b));
    v
}

/// Nearest-rank percentile over an ascending slice; `pct` is 1..=100.
pub(crate) fn nearest_rank(sorted: &[f64], pct: usize) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (pct * sorted.len()).div_ceil(100).max(1);
    Some(sorted[rank - 1])
}

struct Group {
    network_id: String,
    kind: String,
    minute_ms: i64,
    n: i64,
    lost: i64,
    values: Vec<f64>,
}

fn flush_group(conn: &Connection, g: Group) -> rusqlite::Result<()> {
    let values = sorted(g.values);
    let p50 = nearest_rank(&values, 50);
    let p95 = nearest_rank(&values, 95);
    let max = values.last().copied();
    conn.prepare_cached(
        "INSERT INTO rollup_1m(network_id, kind, minute_ms, n, lost, p50, p95, max) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(network_id, kind, minute_ms) DO UPDATE SET \
         n = excluded.n, lost = excluded.lost, p50 = excluded.p50, \
         p95 = excluded.p95, max = excluded.max",
    )?
    .execute(params![
        g.network_id,
        g.kind,
        g.minute_ms,
        g.n,
        g.lost,
        p50,
        p95,
        max
    ])?;
    Ok(())
}

/// Every distinct `(network_id, kind)` in `table` (`samples` or `rollup_1m`),
/// found by seeking from one primary-key prefix to the next instead of
/// scanning rows, so the cost is one index probe per series.
fn series(conn: &Connection, table: &str) -> rusqlite::Result<Vec<(String, String)>> {
    let mut st = conn.prepare(&format!(
        "SELECT network_id, kind FROM {table} \
         WHERE (network_id, kind) > (?1, ?2) ORDER BY network_id, kind LIMIT 1"
    ))?;
    let mut out: Vec<(String, String)> = Vec::new();
    // Empty strings sort before any real id/kind.
    let mut last = (String::new(), String::new());
    loop {
        let next = st
            .query_row(params![last.0, last.1], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e),
            })?;
        match next {
            Some(pair) => {
                last = pair.clone();
                out.push(pair);
            }
            None => return Ok(out),
        }
    }
}

/// Rolls every whole minute in `[from_ms, to_ms)` (both minute-aligned), one
/// primary-key-prefix range scan per `(network, kind)` series. Returns the
/// number of rollup rows upserted.
pub(crate) fn rollup_range(conn: &Connection, from_ms: i64, to_ms: i64) -> rusqlite::Result<usize> {
    let tx = conn.unchecked_transaction()?;
    let mut upserted = 0;
    {
        let mut st = tx.prepare_cached(
            "SELECT ts_ms, value, ok FROM samples \
             WHERE network_id = ?1 AND kind = ?2 AND ts_ms >= ?3 AND ts_ms < ?4 \
             ORDER BY ts_ms",
        )?;
        for (network_id, kind) in series(&tx, "samples")? {
            let mut rows = st.query(params![network_id, kind, from_ms, to_ms])?;
            let mut cur: Option<Group> = None;
            while let Some(r) = rows.next()? {
                let ts: i64 = r.get(0)?;
                let value: Option<f64> = r.get(1)?;
                let ok: i64 = r.get(2)?;
                let minute_ms = floor_minute(ts);
                let g = match cur {
                    Some(ref mut g) if g.minute_ms == minute_ms => g,
                    _ => {
                        if let Some(done) = cur.take() {
                            flush_group(&tx, done)?;
                            upserted += 1;
                        }
                        cur.insert(Group {
                            network_id: network_id.clone(),
                            kind: kind.clone(),
                            minute_ms,
                            n: 0,
                            lost: 0,
                            values: Vec::new(),
                        })
                    }
                };
                g.n += 1;
                if ok == 0 {
                    g.lost += 1;
                }
                if let (1, Some(v)) = (ok, value) {
                    g.values.push(v);
                }
            }
            if let Some(g) = cur.take() {
                flush_group(&tx, g)?;
                upserted += 1;
            }
        }
    }
    tx.commit()?;
    Ok(upserted)
}

/// Upserts the rollup rows for the minute starting at `minute_ms`.
pub fn rollup_minute(conn: &Connection, minute_ms: i64) -> rusqlite::Result<usize> {
    rollup_range(conn, minute_ms, minute_ms + MINUTE_MS)
}

/// Deletes samples older than 7 days and rollups older than 90 days, 10 000
/// rows per transaction. Returns `(samples, rollups)` deleted.
pub fn prune(conn: &Connection, now_ms: i64) -> rusqlite::Result<(usize, usize)> {
    let samples = prune_table(conn, "samples", "ts_ms", now_ms - SAMPLE_RETENTION_MS)?;
    let rollups = prune_table(conn, "rollup_1m", "minute_ms", now_ms - ROLLUP_RETENTION_MS)?;
    // Traces keep the raw-sample retention; they are not part of the counts.
    conn.execute(
        "DELETE FROM traces WHERE ts_ms < ?1",
        params![now_ms - SAMPLE_RETENTION_MS],
    )?;
    for table in ["wifi_scans", "wifi_scan_runs"] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE ts_ms < ?1"),
            params![now_ms - SAMPLE_RETENTION_MS],
        )?;
    }
    Ok((samples, rollups))
}

/// Deletes rows older than `cutoff` one `(network, kind)` series at a time, so
/// every subselect is a primary-key-prefix range scan.
fn prune_table(
    conn: &Connection,
    table: &str,
    ts_col: &str,
    cutoff: i64,
) -> rusqlite::Result<usize> {
    let sql = format!(
        "DELETE FROM {table} WHERE (network_id, kind, {ts_col}) IN \
         (SELECT network_id, kind, {ts_col} FROM {table} \
          WHERE network_id = ?1 AND kind = ?2 AND {ts_col} < ?3 LIMIT ?4)"
    );
    let mut total = 0;
    for (network_id, kind) in series(conn, table)? {
        loop {
            // Each statement is its own transaction.
            let n = conn.execute(&sql, params![network_id, kind, cutoff, PRUNE_BATCH as i64])?;
            total += n;
            if n < PRUNE_BATCH {
                break;
            }
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::open_store;
    use rusqlite::{params, Connection};

    fn setup() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        drop(w);
        let c = Connection::open(&path).unwrap();
        (dir, c)
    }

    fn put(c: &Connection, kind: &str, ts: i64, v: Option<f64>) {
        c.execute(
            "INSERT INTO samples VALUES ('n', ?1, ?2, ?3, ?4)",
            params![kind, ts, v, v.is_some() as i64],
        )
        .unwrap();
    }

    fn count(c: &Connection, sql: &str) -> i64 {
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn floor_minute_and_sorted() {
        assert_eq!(floor_minute(600_000), 600_000);
        assert_eq!(floor_minute(659_999), 600_000);
        assert_eq!(floor_minute(-1), -MINUTE_MS);
        assert_eq!(sorted(vec![3.0, -1.0, 2.0]), vec![-1.0, 2.0, 3.0]);
    }

    #[test]
    fn rollup_computes_count_loss_and_percentiles() {
        let (_d, c) = setup();
        let m = 600_000;
        for (i, v) in [4.0, 5.0, 6.0, 7.0, 100.0].into_iter().enumerate() {
            put(&c, "router", m + i as i64 * 1000, Some(v));
        }
        put(&c, "router", m + 9000, None);
        put(&c, "router", m + 60_000, Some(999.0)); // next minute: excluded
        assert_eq!(rollup_minute(&c, m).unwrap(), 1);
        let row: (i64, i64, f64, f64, f64) = c
            .query_row(
                "SELECT n, lost, p50, p95, max FROM rollup_1m WHERE kind='router' AND minute_ms=?1",
                [m],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(row, (6, 1, 6.0, 100.0, 100.0));
        // Idempotent.
        assert_eq!(rollup_minute(&c, m).unwrap(), 1);
        assert_eq!(count(&c, "SELECT COUNT(*) FROM rollup_1m"), 1);
    }

    #[test]
    fn wifi_rows_older_than_7_days_are_pruned() {
        let (_d, c) = setup();
        let now = 200 * DAY_MS;
        for (ts, bssid) in [(now - 8 * DAY_MS, "old"), (now - 6 * DAY_MS, "new")] {
            c.execute(
                "INSERT INTO wifi_scan_runs VALUES ('n', ?1, 1, NULL, NULL)",
                params![ts],
            )
            .unwrap();
            c.execute(
                "INSERT INTO wifi_scans VALUES ('n', ?1, ?2, NULL, 1, '2.4', 2412, 20, -50, 'open', 0)",
                params![ts, bssid],
            )
            .unwrap();
        }
        prune(&c, now).unwrap();
        assert_eq!(count(&c, "SELECT COUNT(*) FROM wifi_scan_runs"), 1);
        assert_eq!(
            count(&c, "SELECT COUNT(*) FROM wifi_scans WHERE bssid = 'new'"),
            1
        );
        assert_eq!(count(&c, "SELECT COUNT(*) FROM wifi_scans"), 1);
    }

    #[test]
    fn prune_respects_retention() {
        let (_d, c) = setup();
        let now = 200 * DAY_MS;
        put(&c, "router", now - 8 * DAY_MS, Some(1.0));
        put(&c, "router", now - 6 * DAY_MS, Some(1.0));
        for age in [91, 89] {
            c.execute(
                "INSERT INTO rollup_1m VALUES ('n','router',?1,1,0,1,1,1)",
                [now - age * DAY_MS],
            )
            .unwrap();
        }
        assert_eq!(prune(&c, now).unwrap(), (1, 1));
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 1);
        assert_eq!(count(&c, "SELECT COUNT(*) FROM rollup_1m"), 1);
    }

    #[test]
    fn traces_are_pruned_with_samples() {
        let (_d, c) = setup();
        let now = 200 * DAY_MS;
        for age in [8, 6] {
            c.execute(
                "INSERT INTO traces VALUES ('n', ?1, '[]')",
                [now - age * DAY_MS],
            )
            .unwrap();
        }
        prune(&c, now).unwrap();
        assert_eq!(count(&c, "SELECT COUNT(*) FROM traces"), 1);
        assert_eq!(
            count(&c, "SELECT ts_ms FROM traces"),
            now - 6 * DAY_MS,
            "the recent trace stays"
        );
    }

    #[test]
    fn prune_deletes_in_batches_until_done() {
        let (_d, c) = setup();
        let now = 200 * DAY_MS;
        let tx = c.unchecked_transaction().unwrap();
        for i in 0..(PRUNE_BATCH as i64 + 5) {
            put(&c, "router", i, Some(1.0));
        }
        tx.commit().unwrap();
        assert_eq!(prune(&c, now).unwrap().0, PRUNE_BATCH + 5);
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 0);
    }

    #[test]
    fn rollup_and_prune_cover_every_network_and_kind() {
        let (_d, c) = setup();
        let now = 200 * DAY_MS;
        let m = floor_minute(now - DAY_MS);
        for (net, kind) in [("a", "dns"), ("a", "router"), ("b", "router")] {
            c.execute(
                "INSERT INTO samples VALUES (?1, ?2, ?3, 1.0, 1)",
                params![net, kind, m],
            )
            .unwrap();
            c.execute(
                "INSERT INTO samples VALUES (?1, ?2, ?3, 1.0, 1)",
                params![net, kind, now - 8 * DAY_MS],
            )
            .unwrap();
        }
        assert_eq!(rollup_range(&c, m, m + MINUTE_MS).unwrap(), 3);
        assert_eq!(prune(&c, now).unwrap(), (3, 0));
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 3);
    }
}
