//! SQLite persistence: schema, a single writer thread, a bounded retry buffer
//! and corruption recovery.

mod device_read;
mod device_write;
mod diag_read;
mod findings_read;
mod findings_write;
mod history_read;
mod migrations;
mod read;
mod report_read;
mod rollup;
mod wifi_read;
mod wifi_write;
mod writer;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode};

use crate::model::Profile;

pub use device_read::{DeviceEventRow, DeviceList, DeviceRow, KnownDevice, PortInfo};
pub use device_write::{DeviceEvent, DeviceJob, DeviceUpsert, Rotation, ScanRecord, SweepPlan};
pub use diag_read::{chart_from_samples, Chart, Diagnosis};
pub use findings_read::{SecurityRecord, StoredFinding};
pub use findings_write::SecurityJob;
pub use history_read::{MonitorWeek, WeekCell, WeekEvent};
pub use read::{IncidentRow, LayerRow, Overview, ReadPool, Unit};
pub use rollup::{prune, rollup_minute, HOUR_MS, WEEK_MS};
pub use wifi_read::{StoredScan, WifiEvent};
pub use wifi_write::{ScanRun, WifiJob};
pub use writer::{IncidentOp, RetryBuffer, StoreHealth, StoreWriter, WriteBatch};

const NOTE_STOPPED: &str = "monitor stopped";

/// The text stored in `networks.profile`.
pub fn profile_str(p: Profile) -> &'static str {
    match p {
        Profile::Unknown => "unknown",
        Profile::Home => "home",
        Profile::NotMine => "not_mine",
    }
}

/// Inverse of [`profile_str`]; anything unrecognised is `Unknown`.
pub fn parse_profile(s: &str) -> Profile {
    match s {
        "home" => Profile::Home,
        "not_mine" => Profile::NotMine,
        _ => Profile::Unknown,
    }
}

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Migration(rusqlite_migration::Error),
    Io(io::Error),
    /// A read asked for something that is not in the database.
    NotFound,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Sqlite(e) => write!(f, "sqlite error: {e}"),
            StoreError::Migration(e) => write!(f, "migration error: {e}"),
            StoreError::Io(e) => write!(f, "io error: {e}"),
            StoreError::NotFound => write!(f, "not found"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sqlite(e)
    }
}
impl From<rusqlite_migration::Error> for StoreError {
    fn from(e: rusqlite_migration::Error) -> Self {
        StoreError::Migration(e)
    }
}
impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenReport {
    /// Where the corrupt database was moved, if recovery happened.
    pub recovered_from: Option<PathBuf>,
    pub closed_open_incidents: u32,
}

/// True only for errors that mean the file itself is not a usable database.
/// BUSY, LOCKED, CANTOPEN and friends are not corruption.
pub(crate) fn is_corruption(e: &rusqlite::Error) -> bool {
    matches!(
        e,
        rusqlite::Error::SqliteFailure(f, _)
            if matches!(f.code, ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
    )
}

/// Opens, configures and health-checks the file. A corrupt file yields
/// `Ok(None)`; every other failure is an error.
fn try_open(path: &Path) -> Result<Option<Connection>, StoreError> {
    let conn = match Connection::open(path) {
        Ok(c) => c,
        Err(e) if is_corruption(&e) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    match configure_and_check(&conn) {
        Ok(true) => Ok(Some(conn)),
        Ok(false) => Ok(None),
        Err(e) if is_corruption(&e) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Returns Ok(false) when quick_check reports damage.
fn configure_and_check(conn: &Connection) -> rusqlite::Result<bool> {
    let busy = if cfg!(test) {
        Duration::from_millis(100)
    } else {
        Duration::from_secs(5)
    };
    conn.busy_timeout(busy)?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
    let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Ok(false);
    }
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(true)
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// Moves the database and its `-wal` / `-shm` siblings aside. The timestamp is
/// derived from `now_ms` (UTC) so results are deterministic.
fn move_corrupt_aside(path: &Path, now_ms: i64) -> Result<PathBuf, StoreError> {
    let stamp = chrono::DateTime::from_timestamp_millis(now_ms)
        .unwrap_or_default()
        .format("%Y%m%d-%H%M%S")
        .to_string();
    let siblings = ["-wal", "-shm"];
    let mut n = 0u32;
    let tag = loop {
        let tag = if n == 0 {
            format!(".corrupt-{stamp}")
        } else {
            format!(".corrupt-{stamp}-{n}")
        };
        let taken = suffixed(path, &tag).exists()
            || siblings
                .iter()
                .any(|s| suffixed(&suffixed(path, s), &tag).exists());
        if !taken {
            break tag;
        }
        n += 1;
    };
    let target = suffixed(path, &tag);
    fs::rename(path, &target)?;
    for s in siblings {
        let sib = suffixed(path, s);
        if sib.exists() {
            fs::rename(&sib, suffixed(&sib, &tag))?;
        }
    }
    Ok(target)
}

pub fn open_store(path: &Path, now_ms: i64) -> Result<(StoreWriter, OpenReport), StoreError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut recovered_from = None;
    let mut conn = match try_open(path)? {
        Some(c) => c,
        None => {
            let moved = move_corrupt_aside(path, now_ms)?;
            tracing::warn!(from = %path.display(), to = %moved.display(), "corrupt database moved aside");
            recovered_from = Some(moved);
            try_open(path)?.ok_or_else(|| {
                StoreError::Sqlite(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
                    Some("fresh database failed health check".into()),
                ))
            })?
        }
    };
    migrations::migrations().to_latest(&mut conn)?;
    let orphans: Vec<i64> = conn
        .prepare("SELECT id FROM incidents WHERE end_ms IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let closed = conn.execute(
        "UPDATE incidents SET
             end_ms = MAX(start_ms, COALESCE(
                 (SELECT MAX(ts_ms) FROM samples WHERE samples.network_id = incidents.network_id),
                 start_ms)),
             notes = ?1
         WHERE end_ms IS NULL",
        [NOTE_STOPPED],
    )?;
    // Closed by a crash or quit mid-incident: judge them like any other. A
    // verdict failure never stops the store from opening.
    for id in orphans {
        if let Err(e) = writer::store_culprit(&conn, id, now_ms) {
            tracing::warn!(error = %e, incident = id, "incident verdict failed");
        }
    }
    let writer = StoreWriter::spawn(conn);
    Ok((
        writer,
        OpenReport {
            recovered_from,
            closed_open_incidents: closed as u32,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::ffi;

    fn fail(code: i32) -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(ffi::Error::new(code), None)
    }

    #[test]
    fn profile_encoding_round_trips() {
        for p in [Profile::Unknown, Profile::Home, Profile::NotMine] {
            assert_eq!(parse_profile(profile_str(p)), p);
        }
        assert_eq!(parse_profile("garbage"), Profile::Unknown);
    }

    #[test]
    fn classifier_only_flags_notadb_and_corrupt() {
        assert!(is_corruption(&fail(ffi::SQLITE_NOTADB)));
        assert!(is_corruption(&fail(ffi::SQLITE_CORRUPT)));
        assert!(!is_corruption(&fail(ffi::SQLITE_BUSY)));
        assert!(!is_corruption(&fail(ffi::SQLITE_LOCKED)));
        assert!(!is_corruption(&fail(ffi::SQLITE_CANTOPEN)));
        assert!(!is_corruption(&rusqlite::Error::QueryReturnedNoRows));
    }

    #[test]
    fn locked_database_errors_without_renaming() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("netscope.db");
        let (w, _) = open_store(&path, 0).unwrap();
        drop(w);
        let holder = Connection::open(&path).unwrap();
        holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let res = open_store(&path, 1_700_000_000_000);
        assert!(res.is_err());
        assert!(path.exists());
        let corrupt = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
        assert!(!corrupt);
        holder.execute_batch("ROLLBACK").unwrap();
        assert!(open_store(&path, 0).is_ok());
    }

    #[test]
    fn move_aside_suffix_is_utc_and_collisions_get_counter() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("netscope.db");
        let now = 1_700_000_000_000; // 2023-11-14 22:13:20 UTC
        fs::write(&db, b"x").unwrap();
        fs::write(suffixed(&db, "-wal"), b"w").unwrap();
        let first = move_corrupt_aside(&db, now).unwrap();
        assert_eq!(
            first.file_name().unwrap().to_str().unwrap(),
            "netscope.db.corrupt-20231114-221320"
        );
        assert!(dir
            .path()
            .join("netscope.db-wal.corrupt-20231114-221320")
            .exists());
        assert!(!suffixed(&db, "-wal").exists());
        fs::write(&db, b"y").unwrap();
        let second = move_corrupt_aside(&db, now).unwrap();
        assert!(second
            .to_str()
            .unwrap()
            .ends_with("netscope.db.corrupt-20231114-221320-1"));
    }
}
