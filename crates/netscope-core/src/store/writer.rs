//! The single writer thread, its message types and the retry buffer.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::thread::JoinHandle;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::watch;

use crate::diagnose::Mode;
use crate::model::{LayerState, NetworkId, Profile, Sample, SampleKind};
use crate::monitor::detector::CloseReason;
use crate::monitor::record;
use crate::net::isp::RouteTrace;
use crate::security::{Finding, FindingKind, FindingStatus};

use super::device_write::{self, DeviceJob};
use super::findings_write::{self, SecurityJob};
use super::rollup::{floor_minute, prune, rollup_range, MINUTE_MS};
use super::wifi_write::{self, WifiJob};
use super::{profile_str, NOTE_STOPPED};

const CHANNEL_CAPACITY: usize = 256;
const RETRY_MAX_AGE_MS: i64 = 600_000;
const HOUR_MS: i64 = 3_600_000;
/// How long the writer waits for a message before checking its schedule.
#[cfg(not(test))]
const POLL: Duration = Duration::from_secs(1);
#[cfg(test)]
const POLL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Default)]
pub struct WriteBatch {
    pub samples: Vec<Sample>,
    pub state: Option<(NetworkId, i64, BTreeMap<SampleKind, LayerState>)>,
    pub incidents: Vec<IncidentOp>,
    /// `(network id, label, ts_ms)`
    pub network_seen: Option<(NetworkId, String, i64)>,
}

#[derive(Debug, Clone)]
pub enum IncidentOp {
    Open {
        network_id: NetworkId,
        start_ms: i64,
        worst: SampleKind,
        /// The default route was a VPN when the incident opened.
        vpn: bool,
    },
    /// Applies to the network's newest open incident.
    Update {
        network_id: NetworkId,
        worst: SampleKind,
        peak_loss_pct: f64,
        peak_rtt_ms: f64,
    },
    Close {
        network_id: NetworkId,
        end_ms: i64,
        reason: CloseReason,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum StoreHealth {
    Ok,
    Failing { reason: String, buffered: usize },
}

/// Bounded-by-age queue of batches that failed to write.
pub struct RetryBuffer {
    max_age_ms: i64,
    entries: VecDeque<(i64, WriteBatch)>,
    dropped_total: u64,
}

impl RetryBuffer {
    pub fn new(max_age_ms: i64) -> Self {
        Self {
            max_age_ms,
            entries: VecDeque::new(),
            dropped_total: 0,
        }
    }

    /// Cumulative number of batches dropped for being too old.
    pub fn dropped_total(&self) -> u64 {
        self.dropped_total
    }

    fn prune(&mut self, now_ms: i64) {
        let max = self.max_age_ms;
        let before = self.entries.len();
        let oldest_age = self.entries.front().map(|(at, _)| now_ms - *at);
        self.entries.retain(|(at, _)| now_ms - *at <= max);
        let dropped = before - self.entries.len();
        if dropped > 0 {
            self.dropped_total += dropped as u64;
            tracing::warn!(
                dropped,
                oldest_age_ms = oldest_age.unwrap_or(0),
                "retry buffer dropped expired batches"
            );
        }
    }

    pub fn push(&mut self, batch: WriteBatch, now_ms: i64) {
        self.prune(now_ms);
        self.entries.push_back((now_ms, batch));
    }

    /// Batches in insertion order; empties the buffer.
    pub fn drain(&mut self) -> Vec<WriteBatch> {
        self.entries.drain(..).map(|(_, b)| b).collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn drain_entries(&mut self) -> Vec<(i64, WriteBatch)> {
        self.entries.drain(..).collect()
    }

    /// Puts back unwritten entries, keeping their original timestamps.
    fn restore(&mut self, entries: Vec<(i64, WriteBatch)>, now_ms: i64) {
        self.entries = entries.into();
        self.prune(now_ms);
    }
}

/// Work other than sample batches that must go through the single writer.
#[derive(Clone)]
pub(crate) enum WriterJob {
    SetProfile {
        network_id: NetworkId,
        profile: Profile,
    },
    SetSetting {
        key: String,
        value: String,
    },
    RecordTrace {
        network_id: NetworkId,
        trace: RouteTrace,
    },
    /// Dumps the network's samples in `[from_ms, to_ms]` into `dir`.
    RecordDump {
        network_id: NetworkId,
        from_ms: i64,
        to_ms: i64,
        dir: PathBuf,
    },
    /// Device tables; one transaction per job.
    Device(DeviceJob),
    /// Wi-Fi scan tables; one transaction per job.
    Wifi(WifiJob),
    /// Findings tables; one transaction per job.
    Security(SecurityJob),
}

/// Shown in logs: the kind and ids only. Setting values, device and Wi-Fi
/// payloads, trace addresses and paths are redacted.
impl fmt::Debug for WriterJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriterJob::SetProfile {
                network_id,
                profile,
            } => f
                .debug_struct("SetProfile")
                .field("network_id", network_id)
                .field("profile", profile)
                .finish(),
            WriterJob::SetSetting { key, .. } => f
                .debug_struct("SetSetting")
                .field("key", key)
                .field("value", &format_args!("<redacted>"))
                .finish(),
            WriterJob::RecordTrace { network_id, trace } => f
                .debug_struct("RecordTrace")
                .field("network_id", network_id)
                .field("hops", &trace.hops.len())
                .finish(),
            WriterJob::RecordDump {
                network_id,
                from_ms,
                to_ms,
                ..
            } => f
                .debug_struct("RecordDump")
                .field("network_id", network_id)
                .field("from_ms", from_ms)
                .field("to_ms", to_ms)
                .field("dir", &format_args!("<redacted>"))
                .finish(),
            WriterJob::Device(_) => f.write_str("Device(<redacted>)"),
            WriterJob::Wifi(_) => f.write_str("Wifi(<redacted>)"),
            WriterJob::Security(_) => f.write_str("Security(<redacted>)"),
        }
    }
}

enum Msg {
    Batch(WriteBatch),
    Job(WriterJob),
    Flush(SyncSender<()>),
}

pub struct StoreWriter {
    tx: Option<SyncSender<Msg>>,
    handle: Option<JoinHandle<()>>,
    health_rx: watch::Receiver<StoreHealth>,
    #[cfg(test)]
    fault: std::sync::Arc<std::sync::atomic::AtomicU32>,
    #[cfg(test)]
    fault_mid: std::sync::Arc<std::sync::atomic::AtomicU32>,
    #[cfg(test)]
    clock: std::sync::Arc<std::sync::atomic::AtomicI64>,
}

impl StoreWriter {
    pub(super) fn spawn(conn: Connection) -> StoreWriter {
        let (tx, rx) = sync_channel::<Msg>(CHANNEL_CAPACITY);
        let (health_tx, health_rx) = watch::channel(StoreHealth::Ok);
        #[cfg(test)]
        let fault = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        #[cfg(test)]
        let fault_mid = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        #[cfg(test)]
        let clock = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(0));
        let mut worker = Worker {
            conn,
            health: health_tx,
            buffer: RetryBuffer::new(RETRY_MAX_AGE_MS),
            last_rollup_minute: 0,
            last_prune_ms: 0,
            #[cfg(test)]
            fault: std::sync::Arc::clone(&fault),
            #[cfg(test)]
            fault_mid: std::sync::Arc::clone(&fault_mid),
            #[cfg(test)]
            clock: std::sync::Arc::clone(&clock),
        };
        let handle = std::thread::Builder::new()
            .name("netscope-store-writer".into())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| worker.run(&rx)));
                if result.is_err() {
                    let buffered = worker.buffer.len();
                    worker.health.send_replace(StoreHealth::Failing {
                        reason: "store writer thread panicked".into(),
                        buffered,
                    });
                    tracing::error!("store writer thread panicked");
                }
            })
            .expect("spawn store writer thread");
        StoreWriter {
            tx: Some(tx),
            handle: Some(handle),
            health_rx,
            #[cfg(test)]
            fault,
            #[cfg(test)]
            fault_mid,
            #[cfg(test)]
            clock,
        }
    }

    /// Non-blocking. A full or dead channel drops the batch with a warning.
    pub fn send(&self, b: WriteBatch) {
        self.try_send(Msg::Batch(b), "batch");
    }

    fn try_send(&self, msg: Msg, what: &str) {
        let Some(tx) = &self.tx else { return };
        match tx.try_send(msg) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                tracing::warn!(what, "store write queue full; dropping");
            }
            Err(TrySendError::Disconnected(_)) => {
                tracing::warn!(what, "store writer is gone; dropping");
            }
        }
    }

    /// Non-blocking; applied by the writer in order with the batches.
    pub fn set_profile(&self, network_id: &str, profile: Profile) {
        self.try_send(
            Msg::Job(WriterJob::SetProfile {
                network_id: network_id.to_string(),
                profile,
            }),
            "set_profile",
        );
    }

    /// Non-blocking.
    pub fn set_setting(&self, key: &str, value: &str) {
        self.try_send(
            Msg::Job(WriterJob::SetSetting {
                key: key.to_string(),
                value: value.to_string(),
            }),
            "set_setting",
        );
    }

    /// Non-blocking; stores one route trace for the network.
    pub fn record_trace(&self, network_id: &str, trace: RouteTrace) {
        self.try_send(
            Msg::Job(WriterJob::RecordTrace {
                network_id: network_id.to_string(),
                trace,
            }),
            "record_trace",
        );
    }

    /// Non-blocking. Runs after every batch sent before it, so the dump sees
    /// them. A failure is logged and never affects the writer.
    pub fn record_dump(&self, network_id: &str, from_ms: i64, to_ms: i64, dir: PathBuf) {
        self.try_send(
            Msg::Job(WriterJob::RecordDump {
                network_id: network_id.to_string(),
                from_ms,
                to_ms,
                dir,
            }),
            "record_dump",
        );
    }

    /// Non-blocking; applied in order with the batches. A failure is logged by
    /// variant name only.
    pub fn device_job(&self, job: DeviceJob) {
        self.try_send(Msg::Job(WriterJob::Device(job)), "device_job");
    }

    /// Non-blocking; applied in order with the batches. A failure is logged by
    /// variant name only.
    pub fn wifi_job(&self, job: WifiJob) {
        self.try_send(Msg::Job(WriterJob::Wifi(job)), "wifi_job");
    }

    /// Stores one check's findings and its time, in one transaction. Status
    /// and first-seen of known findings are kept. Non-blocking.
    pub fn record_findings(&self, network_id: &str, checked_ms: i64, findings: Vec<Finding>) {
        self.try_send(
            Msg::Job(WriterJob::Security(SecurityJob::RecordFindings {
                network_id: network_id.to_string(),
                checked_ms,
                findings,
            })),
            "record_findings",
        );
    }

    /// Marks one finding Open, Known or Ignored. Non-blocking.
    pub fn set_finding_status(
        &self,
        network_id: &str,
        kind: FindingKind,
        target: &str,
        status: FindingStatus,
    ) {
        self.try_send(
            Msg::Job(WriterJob::Security(SecurityJob::SetStatus {
                network_id: network_id.to_string(),
                kind,
                target: target.to_string(),
                status,
            })),
            "set_finding_status",
        );
    }

    /// Blocks until every batch sent before this call has been processed.
    pub fn flush(&self) {
        let Some(tx) = &self.tx else { return };
        let (ack_tx, ack_rx) = sync_channel(1);
        if tx.send(Msg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
    }

    pub fn health(&self) -> watch::Receiver<StoreHealth> {
        self.health_rx.clone()
    }

    /// Closes the channel, lets the thread make a final write attempt, joins.
    pub fn shutdown(mut self) {
        self.close();
    }

    fn close(&mut self) {
        self.tx = None;
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }

    #[cfg(test)]
    fn fail_next_n(&self, n: u32) {
        self.fault.store(n, std::sync::atomic::Ordering::SeqCst);
    }

    /// The next `n` writes fail after inserting samples, before commit.
    #[cfg(test)]
    fn fail_after_samples_next_n(&self, n: u32) {
        self.fault_mid.store(n, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    fn set_clock(&self, ms: i64) {
        self.clock.store(ms, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for StoreWriter {
    fn drop(&mut self) {
        self.close();
    }
}

struct Worker {
    conn: Connection,
    health: watch::Sender<StoreHealth>,
    buffer: RetryBuffer,
    /// Start of the newest minute the schedule has already handled.
    last_rollup_minute: i64,
    last_prune_ms: i64,
    #[cfg(test)]
    fault: std::sync::Arc<std::sync::atomic::AtomicU32>,
    #[cfg(test)]
    fault_mid: std::sync::Arc<std::sync::atomic::AtomicU32>,
    #[cfg(test)]
    clock: std::sync::Arc<std::sync::atomic::AtomicI64>,
}

impl Worker {
    #[cfg(not(test))]
    fn now_ms(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }

    #[cfg(test)]
    fn now_ms(&self) -> i64 {
        self.clock.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Rolls the last hour once at start, and prunes.
    fn startup_maintenance(&mut self) {
        let now = self.now_ms();
        let cur = floor_minute(now);
        self.last_rollup_minute = cur;
        self.log_rollup(cur - HOUR_MS, cur);
        self.run_prune(now);
    }

    fn log_rollup(&self, from: i64, to: i64) {
        if let Err(e) = rollup_range(&self.conn, from, to) {
            tracing::warn!(error = %e, "minute rollup failed; will retry next minute");
        }
    }

    fn run_prune(&mut self, now: i64) {
        self.last_prune_ms = now;
        match prune(&self.conn, now) {
            Ok((s, r)) if s + r > 0 => tracing::info!(samples = s, rollups = r, "pruned"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "prune failed"),
        }
    }

    /// Each new minute rolls the previous two complete minutes (an idempotent
    /// upsert, so a missed run is repaired); every hour prunes.
    fn schedule(&mut self) {
        let now = self.now_ms();
        let cur = floor_minute(now);
        if cur > self.last_rollup_minute {
            self.last_rollup_minute = cur;
            self.log_rollup(cur - 2 * MINUTE_MS, cur);
        }
        if now - self.last_prune_ms >= HOUR_MS {
            self.run_prune(now);
        }
    }

    fn run_job(&mut self, job: WriterJob) {
        let result = match &job {
            WriterJob::SetProfile {
                network_id,
                profile,
            } => self
                .conn
                .execute(
                    "UPDATE networks SET profile = ?2 WHERE network_id = ?1",
                    params![network_id, profile_str(*profile)],
                )
                .map(|_| ()),
            WriterJob::SetSetting { key, value } => self
                .conn
                .execute(
                    "INSERT INTO settings(key, value) VALUES (?1, ?2) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, value],
                )
                .map(|_| ()),
            WriterJob::RecordTrace { network_id, trace } => serde_json::to_string(&trace.hops)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
                .and_then(|json| {
                    self.conn.execute(
                        "INSERT OR REPLACE INTO traces(network_id, ts_ms, hops_json) \
                             VALUES (?1, ?2, ?3)",
                        params![network_id, trace.ts_ms, json],
                    )
                })
                .map(|_| ()),
            WriterJob::RecordDump {
                network_id,
                from_ms,
                to_ms,
                dir,
            } => {
                match record::dump(&self.conn, network_id, *from_ms, *to_ms, dir) {
                    Ok(p) => tracing::info!(file = %p.display(), "recorded incident fixture"),
                    Err(e) => tracing::warn!(error = %e, "record dump failed"),
                }
                Ok(())
            }
            WriterJob::Device(j) => device_write::apply(&mut self.conn, j),
            WriterJob::Wifi(j) => wifi_write::apply(&mut self.conn, j),
            WriterJob::Security(j) => findings_write::apply(&mut self.conn, j),
        };
        if let Err(e) = result {
            tracing::warn!(error = %e, ?job, "writer job failed");
        }
    }

    fn run(&mut self, rx: &Receiver<Msg>) {
        self.startup_maintenance();
        loop {
            let msg = match rx.recv_timeout(POLL) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            self.schedule();
            match msg {
                Some(Msg::Batch(b)) => self.handle(Some(b)),
                Some(Msg::Job(j)) => self.run_job(j),
                Some(Msg::Flush(ack)) => {
                    let _ = ack.send(());
                }
                None => {}
            }
        }
        // Channel closed: one last attempt at the buffered tail.
        if !self.buffer.is_empty() {
            self.handle(None);
        }
        if !self.buffer.is_empty() {
            tracing::error!(
                unwritten = self.buffer.len(),
                "store shutting down with unwritten batches; data lost"
            );
        }
    }

    /// Writes the buffered batches in order, then `new`. On the first failure
    /// that batch and everything after it go back into the buffer.
    fn handle(&mut self, new: Option<WriteBatch>) {
        let now = self.now_ms();
        self.buffer.prune(now);
        let mut queue = self.buffer.drain_entries();
        let buffered = queue.len();
        if let Some(b) = new {
            queue.push((now, b));
        }
        let mut failure: Option<String> = None;
        let mut remaining = Vec::new();
        // Oldest sample among the buffered batches that made it in now.
        let mut late_from: Option<i64> = None;
        let mut iter = queue.into_iter().enumerate();
        while let Some((i, (at, batch))) = iter.next() {
            match self.write(&batch) {
                Ok(()) => {
                    if i < buffered {
                        let oldest = batch.samples.iter().map(|s| s.ts_ms).min();
                        late_from = late_from.into_iter().chain(oldest).min();
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "store write failed; buffering");
                    failure = Some(e.to_string());
                    remaining.push((at, batch));
                    remaining.extend(iter.map(|(_, entry)| entry));
                    break;
                }
            }
        }
        self.buffer.restore(remaining, now);
        // The schedule only re-rolls the last two minutes. Batches that waited
        // out a longer outage carry minutes it has already passed: roll again
        // from the oldest of them up to the current minute.
        if let Some(oldest) = late_from {
            let cur = floor_minute(now);
            let from = floor_minute(oldest);
            if from < cur {
                self.log_rollup(from, cur);
            }
        }
        let new_health = match failure {
            Some(reason) => StoreHealth::Failing {
                reason,
                buffered: self.buffer.len(),
            },
            None => StoreHealth::Ok,
        };
        self.health.send_if_modified(|h| {
            if *h == new_health {
                false
            } else {
                *h = new_health;
                true
            }
        });
    }

    fn write(&mut self, batch: &WriteBatch) -> rusqlite::Result<()> {
        #[cfg(test)]
        {
            use std::sync::atomic::Ordering;
            // Only this thread decrements, so load-then-store is race-free.
            let n = self.fault.load(Ordering::SeqCst);
            if n > 0 {
                self.fault.store(n - 1, Ordering::SeqCst);
                return Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                    Some("injected fault".into()),
                ));
            }
        }
        #[allow(unused_mut)]
        let mut fail_mid = false;
        #[cfg(test)]
        {
            use std::sync::atomic::Ordering;
            let n = self.fault_mid.load(Ordering::SeqCst);
            if n > 0 {
                self.fault_mid.store(n - 1, Ordering::SeqCst);
                fail_mid = true;
            }
        }
        let closed = write_batch(&mut self.conn, batch, fail_mid)?;
        // The batch is committed. A verdict failure must never undo or retry it.
        let now = self.now_ms();
        for id in closed {
            if let Err(e) = store_culprit(&self.conn, id, now) {
                tracing::warn!(error = %e, incident = id, "incident verdict failed");
            }
        }
        Ok(())
    }
}

/// Runs the verdict over the just-closed incident's evidence window and
/// stores its culprit, confidence (1.0 High / 0.0 Low) and the whole verdict,
/// which is the answer of record once the raw samples age out.
pub(super) fn store_culprit(conn: &Connection, id: i64, now_ms: i64) -> rusqlite::Result<()> {
    let (network_id, start_ms, end_ms, vpn): (String, i64, Option<i64>, bool) = conn.query_row(
        "SELECT network_id, start_ms, end_ms, vpn FROM incidents WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0)),
    )?;
    let end_ms = end_ms.unwrap_or(start_ms).max(start_ms);
    let v = super::diag_read::window_verdict(
        conn,
        &network_id,
        start_ms,
        end_ms,
        vpn,
        now_ms,
        Mode::Past,
    )?;
    let json = serde_json::to_string(&v)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    conn.execute(
        "UPDATE incidents SET culprit = ?2, confidence = ?3, verdict_json = ?4 WHERE id = ?1",
        params![id, v.culprit.as_str(), v.confidence.as_f64(), json],
    )?;
    Ok(())
}

const NEWEST_OPEN: &str = "id = (SELECT id FROM incidents WHERE network_id = ?1 \
     AND end_ms IS NULL ORDER BY start_ms DESC, id DESC LIMIT 1)";

/// The newest latency sample of network `?1` before `?2`, or NULL. One
/// primary-key seek per kind instead of a scan over the network's rows.
const LAST_SAMPLE_BEFORE: &str = "SELECT MAX(t) FROM (\
     SELECT (SELECT MAX(ts_ms) FROM samples WHERE network_id = ?1 AND kind = 'router' AND ts_ms < ?2) AS t \
     UNION ALL SELECT (SELECT MAX(ts_ms) FROM samples WHERE network_id = ?1 AND kind = 'internet' AND ts_ms < ?2) \
     UNION ALL SELECT (SELECT MAX(ts_ms) FROM samples WHERE network_id = ?1 AND kind = 'dns' AND ts_ms < ?2) \
     UNION ALL SELECT (SELECT MAX(ts_ms) FROM samples WHERE network_id = ?1 AND kind = 'isp' AND ts_ms < ?2))";

/// `fail_mid` is only ever true under test: fail after samples, before commit.
/// Returns the ids of the incidents the batch closed, including any orphan
/// closed by a new Open.
fn write_batch(
    conn: &mut Connection,
    batch: &WriteBatch,
    fail_mid: bool,
) -> rusqlite::Result<Vec<i64>> {
    let mut closed = Vec::new();
    let tx = conn.transaction()?;
    {
        let mut ins = tx.prepare_cached(
            "INSERT OR REPLACE INTO samples(network_id, kind, ts_ms, value, ok) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for s in &batch.samples {
            ins.execute(params![
                s.network_id,
                s.kind.as_str(),
                s.ts_ms,
                s.value,
                s.ok as i64
            ])?;
        }
    }
    if fail_mid {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
            Some("injected mid-transaction fault".into()),
        ));
    }
    if let Some((net, ts, states)) = &batch.state {
        let map: BTreeMap<&str, &LayerState> =
            states.iter().map(|(k, v)| (k.as_str(), v)).collect();
        let json = serde_json::to_string(&map)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        tx.execute(
            "INSERT INTO monitor_state(network_id, updated_at_ms, states_json) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(network_id) DO UPDATE SET \
             updated_at_ms = excluded.updated_at_ms, states_json = excluded.states_json",
            params![net, ts, json],
        )?;
    }
    for op in &batch.incidents {
        match op {
            IncidentOp::Open {
                network_id,
                start_ms,
                worst,
                vpn,
            } => {
                // An incident still open here lost its Close. End it at the
                // network's last sample before the new start (as startup does),
                // never later, so an orphan cannot stretch over hours. It is
                // judged after commit like any other closed incident.
                let mut open = tx.prepare_cached(
                    "SELECT id FROM incidents WHERE network_id = ?1 AND end_ms IS NULL",
                )?;
                for id in open.query_map([network_id], |r| r.get::<_, i64>(0))? {
                    closed.push(id?);
                }
                drop(open);
                tx.execute(
                    &format!(
                        "UPDATE incidents SET end_ms = MAX(start_ms, COALESCE(({LAST_SAMPLE_BEFORE}), start_ms)), \
                         notes = ?3 WHERE network_id = ?1 AND end_ms IS NULL"
                    ),
                    params![network_id, start_ms, NOTE_STOPPED],
                )?;
                tx.execute(
                    "INSERT INTO incidents(network_id, start_ms, worst_kind, vpn) \
                     VALUES (?1, ?2, ?3, ?4)",
                    params![network_id, start_ms, worst.as_str(), *vpn as i64],
                )?;
            }
            IncidentOp::Update {
                network_id,
                worst,
                peak_loss_pct,
                peak_rtt_ms,
            } => {
                tx.execute(
                    &format!(
                        "UPDATE incidents SET worst_kind = ?2, peak_loss_pct = ?3, \
                         peak_rtt_ms = ?4 WHERE {NEWEST_OPEN}"
                    ),
                    params![network_id, worst.as_str(), peak_loss_pct, peak_rtt_ms],
                )?;
            }
            IncidentOp::Close {
                network_id,
                end_ms,
                reason,
            } => {
                let id: Option<i64> = tx
                    .query_row(
                        &format!("SELECT id FROM incidents WHERE {NEWEST_OPEN}"),
                        [network_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(id) = id {
                    tx.execute(
                        "UPDATE incidents SET end_ms = ?2, notes = ?3 WHERE id = ?1",
                        params![id, end_ms, reason.note()],
                    )?;
                    closed.push(id);
                }
            }
        }
    }
    if let Some((id, label, ts)) = &batch.network_seen {
        tx.execute(
            "INSERT INTO networks(network_id, label, profile, first_seen_ms, last_seen_ms) \
             VALUES (?1, ?2, ?3, ?4, ?4) \
             ON CONFLICT(network_id) DO UPDATE SET \
             label = excluded.label, last_seen_ms = excluded.last_seen_ms",
            params![id, label, profile_str(Profile::Unknown), ts],
        )?;
    }
    tx.commit()?;
    Ok(closed)
}

#[cfg(test)]
mod tests {
    #[test]
    fn job_debug_output_redacts_names_and_values() {
        use super::super::device_write::DeviceJob;
        let setting = WriterJob::SetSetting {
            key: "isp_name".into(),
            value: "Acme Fibre".into(),
        };
        let rename = WriterJob::Device(DeviceJob::Rename {
            network_id: "n".into(),
            mac: [1, 2, 3, 4, 5, 6],
            name: Some("Kitchen TV".into()),
        });
        let text = format!("{setting:?} {rename:?}");
        assert!(text.contains("isp_name"), "{text}");
        assert!(!text.contains("Acme"), "{text}");
        assert!(!text.contains("Kitchen"), "{text}");
    }

    use super::*;
    use crate::model::{LayerState, Sample, SampleKind};
    use crate::monitor::detector::CloseReason;
    use crate::store::open_store;
    use rusqlite::Connection;
    use std::collections::BTreeMap;

    fn sample(net: &str, ts: i64) -> Sample {
        Sample {
            network_id: net.into(),
            kind: SampleKind::Router,
            ts_ms: ts,
            value: Some(1.5),
            ok: true,
        }
    }

    fn batch(id: &str) -> WriteBatch {
        WriteBatch {
            samples: vec![sample(id, 1)],
            ..Default::default()
        }
    }

    fn ids(v: Vec<WriteBatch>) -> Vec<String> {
        v.into_iter()
            .map(|b| b.samples[0].network_id.clone())
            .collect()
    }

    fn count(c: &Connection, sql: &str) -> i64 {
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn batch_is_written_in_one_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        let mut states = BTreeMap::new();
        states.insert(SampleKind::Router, LayerState::Down);
        w.send(WriteBatch {
            samples: vec![sample("n1", 1), sample("n1", 2), sample("n1", 3)],
            state: Some(("n1".into(), 3, states)),
            incidents: vec![IncidentOp::Open {
                network_id: "n1".into(),
                start_ms: 2,
                worst: SampleKind::Router,
                vpn: false,
            }],
            network_seen: Some(("n1".into(), "Home".into(), 3)),
        });
        w.flush();
        let c = Connection::open(&path).unwrap();
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 3);
        assert_eq!(
            count(&c, "SELECT COUNT(*) FROM incidents WHERE end_ms IS NULL"),
            1
        );
        let json: String = c
            .query_row("SELECT states_json FROM monitor_state", [], |r| r.get(0))
            .unwrap();
        assert_eq!(json, r#"{"router":"Down"}"#);
        let (label, profile): (String, String) = c
            .query_row("SELECT label, profile FROM networks", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((label.as_str(), profile.as_str()), ("Home", "unknown"));
    }

    #[test]
    fn incident_ops_open_update_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        let open = |s| IncidentOp::Open {
            network_id: "n".into(),
            start_ms: s,
            worst: SampleKind::Dns,
            vpn: false,
        };
        w.send(WriteBatch {
            incidents: vec![
                // Update/Close with nothing open do nothing.
                IncidentOp::Close {
                    network_id: "n".into(),
                    end_ms: 1,
                    reason: CloseReason::Recovered,
                },
                open(10),
                IncidentOp::Update {
                    network_id: "n".into(),
                    worst: SampleKind::Isp,
                    peak_loss_pct: 40.0,
                    peak_rtt_ms: 250.0,
                },
                open(20), // closes the first with "monitor stopped" (no samples: at its start)
                IncidentOp::Close {
                    network_id: "n".into(),
                    end_ms: 30,
                    reason: CloseReason::Recovered,
                },
            ],
            ..Default::default()
        });
        w.flush();
        let c = Connection::open(&path).unwrap();
        type Row = (i64, Option<i64>, String, f64, Option<String>);
        let rows: Vec<Row> = c
            .prepare("SELECT start_ms,end_ms,worst_kind,peak_loss_pct,notes FROM incidents ORDER BY start_ms")
            .unwrap()
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(
            rows,
            vec![
                (
                    10,
                    Some(10),
                    "isp".into(),
                    40.0,
                    Some("monitor stopped".into())
                ),
                (20, Some(30), "dns".into(), 0.0, None),
            ]
        );
    }

    #[test]
    fn record_trace_stores_hops_json_and_open_stores_vpn() {
        use crate::net::isp::{HopRole, TraceHop};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.send(WriteBatch {
            incidents: vec![IncidentOp::Open {
                network_id: "n".into(),
                start_ms: 1,
                worst: SampleKind::Dns,
                vpn: true,
            }],
            ..Default::default()
        });
        w.record_trace(
            "n",
            RouteTrace {
                ts_ms: 7,
                hops: vec![TraceHop {
                    ttl: 1,
                    addr: Some("192.168.0.1".into()),
                    rtt_ms: Some(2.0),
                    loss_pct: None,
                    role: HopRole::Router,
                }],
            },
        );
        w.flush();
        let c = Connection::open(&path).unwrap();
        assert_eq!(count(&c, "SELECT vpn FROM incidents"), 1);
        let json: String = c
            .query_row("SELECT hops_json FROM traces WHERE ts_ms = 7", [], |r| {
                r.get(0)
            })
            .unwrap();
        let hops: Vec<TraceHop> = serde_json::from_str(&json).unwrap();
        assert_eq!(hops[0].role, HopRole::Router);
    }

    #[test]
    fn network_seen_never_changes_profile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        let seen = |l: &str, t| WriteBatch {
            network_seen: Some(("n".into(), l.into(), t)),
            ..Default::default()
        };
        w.send(seen("A", 5));
        w.flush();
        Connection::open(&path)
            .unwrap()
            .execute("UPDATE networks SET profile='home'", [])
            .unwrap();
        w.send(seen("B", 9));
        w.flush();
        let c = Connection::open(&path).unwrap();
        let r: (String, String, i64, i64) = c
            .query_row(
                "SELECT label, profile, first_seen_ms, last_seen_ms FROM networks",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(r, ("B".into(), "home".into(), 5, 9));
    }

    #[test]
    fn open_with_one_already_open_closes_it_at_that_networks_last_sample() {
        // The old incident's Close was lost. Its network's samples stop at
        // 9_000; the next Open comes hours later. The orphan must end at
        // 9_000, not stretch to the new start.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.send(WriteBatch {
            samples: vec![
                sample("n", 5000),
                sample("n", 9000),
                sample("other", 50_000),
            ],
            incidents: vec![IncidentOp::Open {
                network_id: "n".into(),
                start_ms: 1000,
                worst: SampleKind::Dns,
                vpn: false,
            }],
            ..Default::default()
        });
        w.send(WriteBatch {
            samples: vec![sample("n", 7_200_000)],
            incidents: vec![IncidentOp::Open {
                network_id: "n".into(),
                start_ms: 7_200_000,
                worst: SampleKind::Router,
                vpn: false,
            }],
            ..Default::default()
        });
        w.flush();
        let c = Connection::open(&path).unwrap();
        let rows: Vec<(i64, Option<i64>, Option<String>)> = c
            .prepare("SELECT start_ms, end_ms, notes FROM incidents ORDER BY start_ms")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(
            rows,
            vec![
                (1000, Some(9000), Some("monitor stopped".into())),
                (7_200_000, None, None),
            ]
        );
    }

    #[test]
    fn open_incidents_are_closed_on_startup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.send(WriteBatch {
            samples: vec![sample("n", 5000), sample("n", 9000)],
            incidents: vec![IncidentOp::Open {
                network_id: "n".into(),
                start_ms: 1000,
                worst: SampleKind::Isp,
                vpn: false,
            }],
            ..Default::default()
        });
        drop(w);
        let (_w2, report) = open_store(&path, 20_000).unwrap();
        assert_eq!(report.closed_open_incidents, 1);
        assert!(report.recovered_from.is_none());
        let c = Connection::open(&path).unwrap();
        let (end, notes): (i64, String) = c
            .query_row("SELECT end_ms, notes FROM incidents", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((end, notes.as_str()), (9000, "monitor stopped"));
    }

    #[test]
    fn retry_buffer_keeps_order_and_drops_older_than_max_age() {
        let mut b = RetryBuffer::new(600_000);
        b.push(batch("a"), 0);
        b.push(batch("b"), 300_000);
        b.push(batch("c"), 700_000);
        assert_eq!(b.len(), 2);
        assert_eq!(ids(b.drain()), vec!["b", "c"]);
        assert_eq!(b.len(), 0);
    }

    #[test]
    fn dropped_total_counts_expired_batches() {
        let mut b = RetryBuffer::new(100);
        assert_eq!(b.dropped_total(), 0);
        b.push(batch("a"), 0);
        b.push(batch("b"), 50);
        b.push(batch("c"), 160); // drops a (160) only; b is 110 old -> dropped too
        assert_eq!(b.dropped_total(), 2);
        b.push(batch("d"), 1000);
        assert_eq!(b.dropped_total(), 3);
    }

    #[test]
    fn failure_mid_transaction_rolls_back_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        let health = w.health();
        w.fail_after_samples_next_n(1);
        w.send(WriteBatch {
            samples: vec![sample("n1", 1), sample("n1", 2)],
            ..Default::default()
        });
        w.flush();
        assert!(matches!(
            &*health.borrow(),
            StoreHealth::Failing { buffered: 1, .. }
        ));
        let c = Connection::open(&path).unwrap();
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 0);
        // The retry then writes it whole.
        w.send(batch("n2"));
        w.flush();
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 3);
        assert_eq!(*health.borrow(), StoreHealth::Ok);
    }

    #[test]
    fn retry_preserves_write_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.fail_next_n(3);
        for i in 1..=4 {
            w.send(WriteBatch {
                incidents: vec![IncidentOp::Open {
                    network_id: format!("n{i}"),
                    start_ms: 100 - i, // descending ts: order must not come from ts
                    worst: SampleKind::Router,
                    vpn: false,
                }],
                ..Default::default()
            });
        }
        w.flush();
        let c = Connection::open(&path).unwrap();
        let order: Vec<String> = c
            .prepare("SELECT network_id FROM incidents ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(order, vec!["n1", "n2", "n3", "n4"]);
    }

    #[test]
    fn writer_prunes_expired_buffered_batches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        let health = w.health();
        w.fail_next_n(1);
        w.send(batch("old"));
        w.flush();
        assert!(matches!(
            &*health.borrow(),
            StoreHealth::Failing { buffered: 1, .. }
        ));
        w.set_clock(700_000);
        w.send(batch("new"));
        w.flush();
        assert_eq!(*health.borrow(), StoreHealth::Ok);
        let c = Connection::open(&path).unwrap();
        assert_eq!(
            count(&c, "SELECT COUNT(*) FROM samples WHERE network_id='old'"),
            0
        );
        assert_eq!(
            count(&c, "SELECT COUNT(*) FROM samples WHERE network_id='new'"),
            1
        );
    }

    #[test]
    fn failing_writes_report_failing_then_recover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        let health = w.health();
        w.fail_next_n(3);
        for i in 1..=3 {
            w.send(WriteBatch {
                samples: vec![sample(&format!("n{i}"), i)],
                ..Default::default()
            });
        }
        w.flush();
        match &*health.borrow() {
            StoreHealth::Failing { buffered, .. } => assert_eq!(*buffered, 3),
            other => panic!("expected Failing, got {other:?}"),
        }
        w.send(WriteBatch {
            samples: vec![sample("n4", 4)],
            ..Default::default()
        });
        w.flush();
        assert_eq!(*health.borrow(), StoreHealth::Ok);
        let c = Connection::open(&path).unwrap();
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 4);
        // Order preserved: ids written n1..n4.
        let first: String = c
            .query_row(
                "SELECT network_id FROM samples ORDER BY ts_ms LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(first, "n1");
    }

    #[test]
    fn rollups_and_prune_run_on_the_writer_clock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        let base = 1_700_000_040_000; // a whole minute
        let mut b = WriteBatch::default();
        for i in 0..4 {
            let mut s = sample("n", base + i * 5000);
            s.value = Some(i as f64);
            b.samples.push(s);
        }
        // An 8-day-old sample that the hourly prune must remove.
        b.samples.push(sample("n", base - 8 * 86_400_000));
        w.set_clock(base + 30_000);
        w.flush(); // the first schedule pass (an empty prune) happens here
        w.send(b);
        w.flush();
        let c = Connection::open(&path).unwrap();
        assert_eq!(count(&c, "SELECT COUNT(*) FROM rollup_1m"), 0);
        // The minute completes: the next schedule pass rolls it.
        w.set_clock(base + 60_000);
        w.flush();
        let (n, max): (i64, f64) = c
            .query_row("SELECT n, max FROM rollup_1m", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((n, max), (4, 3.0));
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 5);
        // An hour later the old sample is pruned.
        w.set_clock(base + 30_000 + 3_600_000);
        w.flush();
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 4);
    }

    #[test]
    fn batches_written_after_a_long_outage_get_their_minutes_rolled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        let base = 1_700_000_040_000; // a whole minute
        w.set_clock(base + 10_000);
        w.flush();
        // The minute's samples fail to write and wait in the retry buffer.
        w.fail_next_n(1);
        let mut b = WriteBatch::default();
        for i in 0..4 {
            b.samples.push(sample("n", base + i * 5000));
        }
        w.send(b);
        w.flush();
        // Five minutes on: the schedule re-rolls only the last two minutes,
        // and the samples are still not in the database.
        w.set_clock(base + 5 * 60_000 + 10_000);
        w.flush();
        // The next write drains the buffer: the old minute must get rolled.
        w.send(batch("n2"));
        w.flush();
        let c = Connection::open(&path).unwrap();
        let n: i64 = c
            .query_row(
                "SELECT n FROM rollup_1m WHERE network_id = 'n' AND minute_ms = ?1",
                [base],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 4);
    }

    #[test]
    fn profile_setting_and_dump_jobs_run_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.send(WriteBatch {
            samples: vec![sample("n", 700_000)],
            network_seen: Some(("n".into(), "Home".into(), 1)),
            ..Default::default()
        });
        w.set_profile("n", Profile::NotMine);
        w.set_setting("theme", "day");
        w.set_setting("theme", "night");
        let out = dir.path().join("fx");
        w.record_dump("n", 100_000, 900_000, out.clone());
        // A failing dump (target is a file) must not kill the writer.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        w.record_dump("n", 0, 1, blocker.join("sub"));
        w.flush();
        let c = Connection::open(&path).unwrap();
        let p: String = c
            .query_row("SELECT profile FROM networks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p, "not_mine");
        let v: String = c
            .query_row("SELECT value FROM settings WHERE key='theme'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(v, "night");
        let t = record::load_fixture(&out.join("700000.json")).unwrap();
        assert_eq!(t.len(), 1);
        w.send(batch("after"));
        w.flush();
        assert_eq!(
            count(&c, "SELECT COUNT(*) FROM samples WHERE network_id='after'"),
            1
        );
    }

    #[test]
    fn shutdown_writes_buffered_tail_and_drop_after_is_safe() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.fail_next_n(1);
        w.send(batch("tail"));
        w.shutdown();
        let c = Connection::open(&path).unwrap();
        assert_eq!(count(&c, "SELECT COUNT(*) FROM samples"), 1);
    }

    #[test]
    fn closing_an_incident_stores_its_culprit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        let mut samples = Vec::new();
        for i in 0..60 {
            for kind in [
                SampleKind::Router,
                SampleKind::Isp,
                SampleKind::Dns,
                SampleKind::Internet,
            ] {
                samples.push(Sample {
                    network_id: "n".into(),
                    kind,
                    ts_ms: 1_000_000 + i * 5_000,
                    value: None,
                    ok: false,
                });
            }
        }
        w.send(WriteBatch {
            samples,
            incidents: vec![
                IncidentOp::Open {
                    network_id: "n".into(),
                    start_ms: 1_000_000,
                    worst: SampleKind::Router,
                    vpn: false,
                },
                IncidentOp::Close {
                    network_id: "n".into(),
                    end_ms: 1_300_000,
                    reason: CloseReason::Recovered,
                },
            ],
            ..Default::default()
        });
        w.flush();
        let c = Connection::open(&path).unwrap();
        let (culprit, conf): (String, f64) = c
            .query_row("SELECT culprit, confidence FROM incidents", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((culprit.as_str(), conf), ("router", 1.0));
    }

    fn dead_router_samples(net: &str, from: i64) -> Vec<Sample> {
        let mut samples = Vec::new();
        for i in 0..60 {
            for kind in [
                SampleKind::Router,
                SampleKind::Isp,
                SampleKind::Dns,
                SampleKind::Internet,
            ] {
                samples.push(Sample {
                    network_id: net.into(),
                    kind,
                    ts_ms: from + i * 5_000,
                    value: None,
                    ok: false,
                });
            }
        }
        samples
    }

    fn open_op(start_ms: i64) -> IncidentOp {
        IncidentOp::Open {
            network_id: "n".into(),
            start_ms,
            worst: SampleKind::Router,
            vpn: false,
        }
    }

    fn stored(c: &Connection, start_ms: i64) -> (Option<String>, Option<String>) {
        c.query_row(
            "SELECT culprit, verdict_json FROM incidents WHERE start_ms = ?1",
            [start_ms],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    }

    #[test]
    fn closing_an_incident_stores_its_verdict() {
        // I6: the verdict of record, for when raw samples have aged out.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.send(WriteBatch {
            samples: dead_router_samples("n", 1_000_000),
            incidents: vec![
                open_op(1_000_000),
                IncidentOp::Close {
                    network_id: "n".into(),
                    end_ms: 1_300_000,
                    reason: CloseReason::Recovered,
                },
            ],
            ..Default::default()
        });
        w.flush();
        let c = Connection::open(&path).unwrap();
        let (_, json) = stored(&c, 1_000_000);
        let v: crate::diagnose::Verdict = serde_json::from_str(&json.expect("stored")).unwrap();
        assert_eq!(v.culprit, crate::diagnose::Culprit::Router);
        // Wired (no Wi-Fi samples): the headline says nothing about Wi-Fi.
        assert_eq!(v.headline, "It was your router.");
    }

    #[test]
    fn an_incident_whose_close_was_lost_still_gets_a_culprit() {
        // Minor 2: the next Open closes the orphan; it is judged too.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.send(WriteBatch {
            samples: dead_router_samples("n", 1_000_000),
            incidents: vec![open_op(1_000_000)],
            ..Default::default()
        });
        w.send(WriteBatch {
            incidents: vec![open_op(7_200_000)],
            ..Default::default()
        });
        w.flush();
        let c = Connection::open(&path).unwrap();
        let (culprit, json) = stored(&c, 1_000_000);
        assert_eq!(culprit.as_deref(), Some("router"));
        assert!(json.is_some());
        assert_eq!(stored(&c, 7_200_000), (None, None), "still open");
    }

    #[test]
    fn an_incident_closed_at_startup_still_gets_a_culprit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        w.send(WriteBatch {
            samples: dead_router_samples("n", 1_000_000),
            incidents: vec![open_op(1_000_000)],
            ..Default::default()
        });
        drop(w);
        let (_w2, report) = open_store(&path, 2_000_000).unwrap();
        assert_eq!(report.closed_open_incidents, 1);
        let c = Connection::open(&path).unwrap();
        let (culprit, json) = stored(&c, 1_000_000);
        assert_eq!(culprit.as_deref(), Some("router"));
        assert!(json.is_some());
    }

    #[test]
    fn verdict_failure_never_fails_the_batch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.db");
        let (w, _) = open_store(&path, 0).unwrap();
        // No samples at all for the incident window.
        w.send(WriteBatch {
            incidents: vec![
                IncidentOp::Open {
                    network_id: "n".into(),
                    start_ms: 10,
                    worst: SampleKind::Router,
                    vpn: false,
                },
                IncidentOp::Close {
                    network_id: "n".into(),
                    end_ms: 20,
                    reason: CloseReason::Recovered,
                },
            ],
            ..Default::default()
        });
        w.flush();
        let c = Connection::open(&path).unwrap();
        assert_eq!(
            count(&c, "SELECT COUNT(*) FROM incidents WHERE end_ms = 20"),
            1
        );
        let culprit: Option<String> = c
            .query_row("SELECT culprit FROM incidents", [], |r| r.get(0))
            .unwrap();
        assert!(matches!(culprit.as_deref(), None | Some("none")));
        assert_eq!(*w.health().borrow(), StoreHealth::Ok);
    }
}
