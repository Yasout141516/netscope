//! Wi-Fi scan writes: every job is one transaction on the writer's
//! connection. Nothing here logs an SSID or a BSSID.

use std::fmt;

use rusqlite::{params, Connection};

use crate::wifi::Bss;

/// One scan as the radio reported it, plus who this PC was joined to right
/// after it.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ScanRun {
    pub ts_ms: i64,
    pub duration_ms: u32,
    pub your_ssid: Option<String>,
    pub your_bssid: Option<String>,
}

/// Work on the Wi-Fi tables. `Debug` prints the variant name only, so a job
/// that fails never puts an SSID or BSSID in the log.
#[derive(Clone)]
pub enum WifiJob {
    RecordScan {
        network_id: String,
        run: ScanRun,
        bss: Vec<Bss>,
    },
}

impl fmt::Debug for WifiJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WifiJob::RecordScan { .. } => "RecordScan",
        })
    }
}

pub(crate) fn apply(conn: &mut Connection, job: &WifiJob) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    match job {
        WifiJob::RecordScan {
            network_id,
            run,
            bss,
        } => record_scan(&tx, network_id, run, bss)?,
    }
    tx.commit()
}

fn record_scan(
    conn: &Connection,
    network_id: &str,
    run: &ScanRun,
    bss: &[Bss],
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO wifi_scan_runs(network_id, ts_ms, duration_ms, your_ssid, your_bssid) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![network_id, run.ts_ms, run.duration_ms, run.your_ssid, run.your_bssid],
    )?;
    // A BSSID heard twice in one scan keeps its strongest reading.
    let mut insert = conn.prepare_cached(
        "INSERT INTO wifi_scans(network_id, ts_ms, bssid, ssid, channel, band, center_mhz, width_mhz, \
                                rssi, security, wps) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(network_id, ts_ms, bssid) DO UPDATE SET \
             ssid = excluded.ssid, channel = excluded.channel, band = excluded.band, \
             center_mhz = excluded.center_mhz, width_mhz = excluded.width_mhz, \
             rssi = excluded.rssi, security = excluded.security, wps = excluded.wps \
         WHERE excluded.rssi > rssi",
    )?;
    for b in bss {
        insert.execute(params![
            network_id,
            run.ts_ms,
            b.bssid,
            b.ssid,
            b.channel,
            b.band.as_str(),
            b.center_mhz,
            b.width_mhz,
            b.rssi_dbm,
            b.security.as_str(),
            b.wps,
        ])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_job_debug_hides_ssids() {
        let job = WifiJob::RecordScan {
            network_id: "n".into(),
            run: ScanRun {
                ts_ms: 1,
                duration_ms: 2,
                your_ssid: Some("Secret".into()),
                your_bssid: None,
            },
            bss: vec![crate::wifi::test_bss(
                Some("Secret"),
                "AA:BB:CC:DD:EE:01",
                6,
                -50,
            )],
        };
        assert_eq!(format!("{job:?}"), "RecordScan");
    }
}
