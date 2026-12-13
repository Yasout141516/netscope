//! Minute rollups and retention pruning. Both run on the writer thread's
//! connection.

use rusqlite::{params, Connection};

pub(crate) const DAY_MS: i64 = 86_400_000;
const MINUTE_MS: i64 = 60_000;
const SAMPLE_RETENTION_MS: i64 = 7 * DAY_MS;
const ROLLUP_RETENTION_MS: i64 = 90 * DAY_MS;
pub(crate) const PRUNE_BATCH: usize = 10_000;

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
    let mut values = g.values;
    values.sort_by(|a, b| a.total_cmp(b));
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

/// Rolls every whole minute in `[from_ms, to_ms)` (both minute-aligned) with a
/// single scan. Returns the number of rollup rows upserted.
pub(crate) fn rollup_range(conn: &Connection, from_ms: i64, to_ms: i64) -> rusqlite::Result<usize> {
    let tx = conn.unchecked_transaction()?;
    let mut upserted = 0;
    {
        let mut st = tx.prepare_cached(
            "SELECT network_id, kind, ts_ms, value, ok FROM samples \
             WHERE ts_ms >= ?1 AND ts_ms < ?2 ORDER BY network_id, kind, ts_ms",
        )?;
        let mut rows = st.query(params![from_ms, to_ms])?;
        let mut cur: Option<Group> = None;
        while let Some(r) = rows.next()? {
            let network_id: String = r.get(0)?;
            let kind: String = r.get(1)?;
            let ts: i64 = r.get(2)?;
            let value: Option<f64> = r.get(3)?;
            let ok: i64 = r.get(4)?;
            let minute_ms = ts - ts.rem_euclid(MINUTE_MS);
            let same = cur.as_ref().is_some_and(|g| {
                g.network_id == network_id && g.kind == kind && g.minute_ms == minute_ms
            });
            if !same {
                if let Some(g) = cur.take() {
                    flush_group(&tx, g)?;
                    upserted += 1;
                }
                cur = Some(Group {
                    network_id,
                    kind,
                    minute_ms,
                    n: 0,
                    lost: 0,
                    values: Vec::new(),
                });
            }
            let g = cur.as_mut().expect("group set above");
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
    let samples = delete_batches(
        conn,
        "DELETE FROM samples WHERE (network_id, kind, ts_ms) IN \
         (SELECT network_id, kind, ts_ms FROM samples WHERE ts_ms < ?1 LIMIT ?2)",
        now_ms - SAMPLE_RETENTION_MS,
    )?;
    let rollups = delete_batches(
        conn,
        "DELETE FROM rollup_1m WHERE (network_id, kind, minute_ms) IN \
         (SELECT network_id, kind, minute_ms FROM rollup_1m WHERE minute_ms < ?1 LIMIT ?2)",
        now_ms - ROLLUP_RETENTION_MS,
    )?;
    Ok((samples, rollups))
}

fn delete_batches(conn: &Connection, sql: &str, cutoff: i64) -> rusqlite::Result<usize> {
    let mut total = 0;
    loop {
        // Each statement is its own transaction.
        let n = conn.execute(sql, params![cutoff, PRUNE_BATCH as i64])?;
        total += n;
        if n < PRUNE_BATCH {
            return Ok(total);
        }
    }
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
}
