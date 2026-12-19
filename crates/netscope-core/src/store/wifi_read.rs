//! Wi-Fi reads: the latest stored scan and the Wi-Fi event list.

use rusqlite::{params, Connection, OptionalExtension};

use crate::wifi::{Band, Bss, Security, WEAK_BELOW_DBM};

use super::rollup::{DAY_MS, MINUTE_MS};
use super::wifi_write::ScanRun;
use super::{ReadPool, StoreError};

const MAX_EVENTS: usize = 20;
/// Consecutive samples further apart than this end a weak spell.
const SPELL_GAP_MS: i64 = 15_000;
/// A weak spell shorter than this is not worth an event.
const SPELL_MIN_MS: i64 = 3 * MINUTE_MS;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct StoredScan {
    pub run: ScanRun,
    pub bss: Vec<Bss>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "kind")]
pub enum WifiEvent {
    /// `networks` counts distinct SSIDs, each hidden BSS separately.
    ScanComplete {
        ts_ms: i64,
        networks: u32,
        duration_ms: u32,
    },
    WeakSignal {
        start_ms: i64,
        minutes: u32,
        worst_dbm: i32,
    },
}

impl WifiEvent {
    fn ts_ms(&self) -> i64 {
        match self {
            WifiEvent::ScanComplete { ts_ms, .. } => *ts_ms,
            WifiEvent::WeakSignal { start_ms, .. } => *start_ms,
        }
    }
}

impl ReadPool {
    /// The newest stored scan for this network, if any.
    pub async fn latest_wifi_scan(
        &self,
        network_id: &str,
    ) -> Result<Option<StoredScan>, StoreError> {
        let id = network_id.to_string();
        self.run(move |c| latest_sync(c, &id)).await
    }

    /// The last 24 h of scans and weak spells, newest first, at most 20.
    pub async fn wifi_events(
        &self,
        network_id: &str,
        now_ms: i64,
    ) -> Result<Vec<WifiEvent>, StoreError> {
        let id = network_id.to_string();
        self.run(move |c| events_sync(c, &id, now_ms)).await
    }
}

fn latest_sync(c: &Connection, network_id: &str) -> Result<Option<StoredScan>, StoreError> {
    let run = c
        .prepare_cached(
            "SELECT ts_ms, duration_ms, your_ssid, your_bssid FROM wifi_scan_runs \
             WHERE network_id = ?1 ORDER BY ts_ms DESC LIMIT 1",
        )?
        .query_row([network_id], |r| {
            Ok(ScanRun {
                ts_ms: r.get(0)?,
                duration_ms: r.get(1)?,
                your_ssid: r.get(2)?,
                your_bssid: r.get(3)?,
            })
        })
        .optional()?;
    let Some(run) = run else { return Ok(None) };
    let mut stmt = c.prepare_cached(
        "SELECT bssid, ssid, channel, band, center_mhz, width_mhz, rssi, security, wps \
         FROM wifi_scans WHERE network_id = ?1 AND ts_ms = ?2 ORDER BY rssi DESC, bssid",
    )?;
    let bss = stmt
        .query_map(params![network_id, run.ts_ms], |r| {
            let band: String = r.get(3)?;
            let security: String = r.get(7)?;
            Ok(Bss {
                bssid: r.get(0)?,
                ssid: r.get(1)?,
                channel: r.get(2)?,
                // A value written by a newer build degrades instead of failing.
                band: Band::parse(&band).unwrap_or(Band::Ghz24),
                center_mhz: r.get(4)?,
                width_mhz: r.get(5)?,
                rssi_dbm: r.get(6)?,
                security: Security::parse(&security).unwrap_or(Security::Open),
                wps: r.get(8)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(StoredScan { run, bss }))
}

fn events_sync(
    c: &Connection,
    network_id: &str,
    now_ms: i64,
) -> Result<Vec<WifiEvent>, StoreError> {
    let since = now_ms - DAY_MS;
    let mut events = Vec::new();

    let mut runs = c.prepare_cached(
        "SELECT r.ts_ms, r.duration_ms, \
                (SELECT COUNT(DISTINCT s.ssid) + COALESCE(SUM(s.ssid IS NULL), 0) \
                 FROM wifi_scans s WHERE s.network_id = r.network_id AND s.ts_ms = r.ts_ms) \
         FROM wifi_scan_runs r WHERE r.network_id = ?1 AND r.ts_ms >= ?2 \
         ORDER BY r.ts_ms DESC LIMIT ?3",
    )?;
    let rows = runs.query_map(params![network_id, since, MAX_EVENTS as i64], |r| {
        Ok(WifiEvent::ScanComplete {
            ts_ms: r.get(0)?,
            duration_ms: r.get(1)?,
            networks: r.get(2)?,
        })
    })?;
    for e in rows {
        events.push(e?);
    }

    let mut samples = c.prepare_cached(
        "SELECT ts_ms, value FROM samples \
         WHERE network_id = ?1 AND kind = ?2 AND ts_ms >= ?3 AND ok = 1 AND value IS NOT NULL \
         ORDER BY ts_ms",
    )?;
    let rows = samples.query_map(
        params![
            network_id,
            crate::model::SampleKind::WifiRssi.as_str(),
            since
        ],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?)),
    )?;
    let mut failed = None;
    let series = rows.map_while(|r| match r {
        Ok(v) => Some(v),
        Err(e) => {
            failed = Some(e);
            None
        }
    });
    events.extend(weak_spells(series));
    if let Some(e) = failed {
        return Err(e.into());
    }

    events.sort_by_key(|e| std::cmp::Reverse(e.ts_ms()));
    events.truncate(MAX_EVENTS);
    Ok(events)
}

/// Runs of readings below the weak line, at most 15 s apart, lasting 3 min.
fn weak_spells(series: impl IntoIterator<Item = (i64, f64)>) -> Vec<WifiEvent> {
    let weak = f64::from(WEAK_BELOW_DBM);
    let mut out = Vec::new();
    // (start, last, worst)
    let mut spell: Option<(i64, i64, f64)> = None;
    let mut close = |spell: Option<(i64, i64, f64)>| {
        if let Some((start, last, worst)) = spell {
            if last - start >= SPELL_MIN_MS {
                out.push(WifiEvent::WeakSignal {
                    start_ms: start,
                    minutes: ((last - start) / MINUTE_MS) as u32,
                    worst_dbm: worst as i32,
                });
            }
        }
    };
    for (ts, v) in series {
        if v >= weak {
            close(spell.take());
            continue;
        }
        spell = match spell {
            Some((start, last, worst)) if ts - last <= SPELL_GAP_MS => {
                Some((start, ts, worst.min(v)))
            }
            other => {
                close(other);
                Some((ts, ts, v))
            }
        };
    }
    close(spell);
    out
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::super::device_write::fixtures::{fx, Fx, NET};
    use super::super::wifi_write::WifiJob;
    use super::*;
    use crate::wifi::test_bss;

    fn run(ts_ms: i64) -> ScanRun {
        ScanRun {
            ts_ms,
            duration_ms: 1500,
            your_ssid: Some("Home".into()),
            your_bssid: Some("AA:BB:CC:DD:EE:01".into()),
        }
    }

    fn record(f: &Fx, net: &str, ts: i64, bss: Vec<Bss>) {
        f.w.wifi_job(WifiJob::RecordScan {
            network_id: net.into(),
            run: run(ts),
            bss,
        });
        f.w.flush();
    }

    fn put_rssi(f: &Fx, ts: i64, v: f64) {
        Connection::open(&f.path)
            .unwrap()
            .execute(
                "INSERT INTO samples VALUES (?1, 'wifi_rssi', ?2, ?3, 1)",
                params![NET, ts, v],
            )
            .unwrap();
    }

    #[tokio::test]
    async fn recorded_scan_reads_back_as_the_latest() {
        let f = fx();
        let old = vec![test_bss(Some("Old"), "AA:BB:CC:DD:EE:09", 1, -60)];
        let new = vec![
            test_bss(Some("Home"), "AA:BB:CC:DD:EE:01", 6, -48),
            test_bss(None, "AA:BB:CC:DD:EE:02", 11, -70),
        ];
        record(&f, NET, 1000, old);
        record(&f, NET, 2000, new.clone());
        let pool = ReadPool::open(&f.path).unwrap();
        let got = pool.latest_wifi_scan(NET).await.unwrap().unwrap();
        assert_eq!(got.run, run(2000));
        assert_eq!(got.bss, new);
        assert!(pool.latest_wifi_scan("other").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn latest_scan_is_per_network() {
        let f = fx();
        record(
            &f,
            "a",
            5000,
            vec![test_bss(Some("A"), "AA:BB:CC:DD:EE:01", 1, -50)],
        );
        record(
            &f,
            "b",
            1000,
            vec![test_bss(Some("B"), "AA:BB:CC:DD:EE:02", 6, -50)],
        );
        let pool = ReadPool::open(&f.path).unwrap();
        let a = pool.latest_wifi_scan("a").await.unwrap().unwrap();
        let b = pool.latest_wifi_scan("b").await.unwrap().unwrap();
        assert_eq!((a.run.ts_ms, a.bss[0].ssid.as_deref()), (5000, Some("A")));
        assert_eq!((b.run.ts_ms, b.bss[0].ssid.as_deref()), (1000, Some("B")));
    }

    #[tokio::test]
    async fn duplicate_bssid_in_one_scan_keeps_the_strongest() {
        let f = fx();
        record(
            &f,
            NET,
            1000,
            vec![
                test_bss(Some("Home"), "AA:BB:CC:DD:EE:01", 6, -70),
                test_bss(Some("Home"), "AA:BB:CC:DD:EE:01", 6, -45),
                test_bss(Some("Home"), "AA:BB:CC:DD:EE:01", 6, -60),
            ],
        );
        let pool = ReadPool::open(&f.path).unwrap();
        let got = pool.latest_wifi_scan(NET).await.unwrap().unwrap();
        assert_eq!(got.bss.len(), 1);
        assert_eq!(got.bss[0].rssi_dbm, -45);
    }

    #[tokio::test]
    async fn scan_events_count_networks_not_bssids() {
        let f = fx();
        record(
            &f,
            NET,
            1000,
            vec![
                test_bss(Some("Home"), "AA:BB:CC:DD:EE:01", 1, -50),
                test_bss(Some("Home"), "AA:BB:CC:DD:EE:02", 6, -55),
                test_bss(Some("Home"), "AA:BB:CC:DD:EE:03", 36, -60),
                test_bss(None, "AA:BB:CC:DD:EE:04", 6, -70),
                test_bss(None, "AA:BB:CC:DD:EE:05", 11, -72),
                test_bss(Some("Flat"), "AA:BB:CC:DD:EE:06", 11, -80),
            ],
        );
        let pool = ReadPool::open(&f.path).unwrap();
        let ev = pool.wifi_events(NET, 2000).await.unwrap();
        assert_eq!(
            ev,
            [WifiEvent::ScanComplete {
                ts_ms: 1000,
                networks: 4,
                duration_ms: 1500
            }]
        );
    }

    #[tokio::test]
    async fn weak_spell_needs_three_minutes_below_minus_75() {
        let f = fx();
        for i in 0..=48 {
            put_rssi(&f, 10_000 + i * 5000, -77.0 - (i % 3) as f64);
        }
        let pool = ReadPool::open(&f.path).unwrap();
        let ev = pool.wifi_events(NET, 400_000).await.unwrap();
        assert_eq!(
            ev,
            [WifiEvent::WeakSignal {
                start_ms: 10_000,
                minutes: 4,
                worst_dbm: -79
            }]
        );

        let g = fx();
        for i in 0..=24 {
            put_rssi(&g, 10_000 + i * 5000, -79.0);
        }
        let pool = ReadPool::open(&g.path).unwrap();
        assert!(pool.wifi_events(NET, 400_000).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_gap_over_15_s_splits_a_spell() {
        let f = fx();
        // Two 2-minute runs with a 20 s hole: neither reaches 3 minutes.
        for i in 0..=24 {
            put_rssi(&f, 10_000 + i * 5000, -80.0);
        }
        for i in 0..=24 {
            put_rssi(&f, 150_000 + i * 5000, -80.0);
        }
        let pool = ReadPool::open(&f.path).unwrap();
        assert!(pool.wifi_events(NET, 400_000).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn events_cover_24_hours_newest_first_capped_at_20() {
        let f = fx();
        let now = 3 * DAY_MS;
        let hour = 3_600_000;
        // One run outside the window, 24 inside.
        record(
            &f,
            NET,
            now - 25 * hour,
            vec![test_bss(Some("A"), "AA:BB:CC:DD:EE:01", 1, -50)],
        );
        for h in 0..24 {
            record(
                &f,
                NET,
                now - h * hour - 1000,
                vec![test_bss(Some("A"), "AA:BB:CC:DD:EE:01", 1, -50)],
            );
        }
        let pool = ReadPool::open(&f.path).unwrap();
        let ev = pool.wifi_events(NET, now).await.unwrap();
        assert_eq!(ev.len(), 20);
        let ts: Vec<i64> = ev.iter().map(WifiEvent::ts_ms).collect();
        assert!(ts.windows(2).all(|w| w[0] > w[1]), "newest first");
        assert_eq!(ts[0], now - 1000);
        assert!(ts.iter().all(|t| *t >= now - DAY_MS));
        // Half an hour on, only the newest run is still inside the window.
        let later = pool
            .wifi_events(NET, now + DAY_MS - 30 * 60_000)
            .await
            .unwrap();
        assert_eq!(later.len(), 1);
    }
}
