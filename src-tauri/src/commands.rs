//! IPC commands. Each `#[tauri::command]` is a thin wrapper over a plain async
//! `*_impl` function so tests can drive the logic without a Tauri runtime.

use std::sync::{Arc, Mutex};

use netscope_core::diagnose::live::Progress;
use netscope_core::discover::clean_name;
use netscope_core::model::{MonitorHealth, Profile, Range};
use netscope_core::monitor::system_clock;
use netscope_core::store::{
    chart_from_samples, Diagnosis, IncidentRow, MonitorWeek, Overview, ReadPool, StoreError,
    StoreHealth, StoreWriter, HOUR_MS, WEEK_MS,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, State};

use crate::events::{emit, DiagnoseProgress, NetworkChanged};

use crate::state::{lock, AppState, DiagnosisSlot, LiveRunner};

/// The right-now chart shows this much of the monitor's recent history.
const RIGHT_NOW_SPAN_MS: i64 = 24 * 60_000;
pub(crate) const COULDNT_RUN: &str = "Couldn't run the test. Try again.";
pub(crate) const COULDNT_READ: &str = "Couldn't read history.";
const INCIDENT_GONE: &str = "That incident is no longer available.";
/// Most incidents `list_incidents` returns.
const MAX_INCIDENTS: u32 = 50;

const KEY_THEME: &str = "theme";
/// The UI treats this error text as "waiting for the first reading".
pub const NO_NETWORK_YET: &str = "No network yet";
/// Why Home was refused for a network without a readable router address.
pub const HOME_NEEDS_ROUTER_ID: &str =
    "NetScope can't identify this network's router, so it can't be treated as home.";
const KEY_DENSITY: &str = "density";
pub(crate) const KEY_ISP_NAME: &str = "isp_name";
/// Longest provider name kept, in characters.
const MAX_ISP_NAME_CHARS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum ThemeChoice {
    Graphite,
    Paper,
    Midnight,
    Forest,
    Dusk,
    Contrast,
    FollowWindows,
}

impl ThemeChoice {
    fn as_str(self) -> &'static str {
        match self {
            ThemeChoice::Graphite => "graphite",
            ThemeChoice::Paper => "paper",
            ThemeChoice::Midnight => "midnight",
            ThemeChoice::Forest => "forest",
            ThemeChoice::Dusk => "dusk",
            ThemeChoice::Contrast => "contrast",
            ThemeChoice::FollowWindows => "follow-windows",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "graphite" => ThemeChoice::Graphite,
            "paper" => ThemeChoice::Paper,
            "midnight" => ThemeChoice::Midnight,
            "forest" => ThemeChoice::Forest,
            "dusk" => ThemeChoice::Dusk,
            "contrast" => ThemeChoice::Contrast,
            "follow-windows" => ThemeChoice::FollowWindows,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum Density {
    Compact,
    Comfortable,
}

impl Density {
    fn as_str(self) -> &'static str {
        match self {
            Density::Compact => "compact",
            Density::Comfortable => "comfortable",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "compact" => Some(Density::Compact),
            "comfortable" => Some(Density::Comfortable),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub density: Density,
    /// The provider's name for the ISP report; empty when unset.
    pub isp_name: String,
}

/// Everything the UI would otherwise learn from events it may have missed
/// while the window was loading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct Status {
    pub monitor: MonitorHealth,
    pub store: StoreHealth,
    pub network: Option<NetworkChanged>,
    /// Set when a corrupt database was moved aside at startup: where the old
    /// file was kept. The UI shows a one-time notice.
    pub recovered_from: Option<String>,
}

pub fn get_status_impl(state: &AppState) -> Status {
    Status {
        monitor: state.monitor_health(),
        store: state.writer.health().borrow().clone(),
        network: state.network_status(),
        recovered_from: state.recovered_from(),
    }
}

/// The monitor's current network, or `NO_NETWORK_YET` for the UI.
pub(crate) fn require_network(state: &AppState) -> Result<String, String> {
    state
        .current_network()
        .ok_or_else(|| NO_NETWORK_YET.to_string())
}

/// The current network's id, only while its last status marks it Home;
/// `not_home` otherwise. Unlike the device scan gate, a VPN or a missing
/// router id doesn't refuse: this is for reads of what is already stored.
pub(crate) fn require_home(state: &AppState, not_home: &'static str) -> Result<String, String> {
    let id = require_network(state)?;
    let home = state.network_status().is_some_and(|n| {
        n.network_id.as_deref() == Some(id.as_str()) && n.profile == Profile::Home
    });
    if home {
        Ok(id)
    } else {
        Err(not_home.to_string())
    }
}

/// Logs why the right-now test could not run and gives the UI's text for it.
fn couldnt_run(e: impl std::fmt::Display, what: &str) -> String {
    tracing::warn!(error = %e, "{what}");
    COULDNT_RUN.to_string()
}

pub async fn get_overview_impl(state: &AppState, range: Range) -> Result<Overview, String> {
    let id = require_network(state)?;
    let now_ms = system_clock()();
    match state.reads.overview(&id, range, now_ms).await {
        Ok(o) => Ok(o),
        // A new network is announced before its first batch is written.
        Err(StoreError::NotFound) => Err(NO_NETWORK_YET.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// How far back the Monitor week may start before the window is reset.
const MAX_WEEK_AGE_MS: i64 = 8 * 24 * HOUR_MS;
/// Largest UTC offset in use is +14:00; the lowest is -12:00.
pub(crate) const MAX_TZ_OFFSET_MIN: i32 = 840;

/// A UI-sent offset in minutes east of UTC, clamped to ±840.
pub(crate) fn clamp_tz(min: i32) -> i32 {
    min.clamp(-MAX_TZ_OFFSET_MIN, MAX_TZ_OFFSET_MIN)
}

/// The window actually read: `from_ms` as sent when within the last 8 days,
/// else the last 168 hours; the offset clamped to ±840.
fn monitor_window(from_ms: i64, tz_offset_min: i32, now_ms: i64) -> (i64, i32) {
    let from = if (now_ms - MAX_WEEK_AGE_MS..=now_ms).contains(&from_ms) {
        from_ms
    } else {
        now_ms - WEEK_MS
    };
    (from, clamp_tz(tz_offset_min))
}

/// The Monitor week. `tz_offset_min` is clamped to ±840; a `from_ms` outside the
/// last 8 days becomes the last 168 hours.
pub async fn get_monitor_week_impl(
    state: &AppState,
    from_ms: i64,
    tz_offset_min: i32,
) -> Result<MonitorWeek, String> {
    let id = require_network(state)?;
    let now_ms = system_clock()();
    let (from_ms, tz) = monitor_window(from_ms, tz_offset_min, now_ms);
    match state.reads.monitor_week(&id, from_ms, tz, now_ms).await {
        Ok(w) => Ok(w),
        Err(StoreError::NotFound) => Err(NO_NETWORK_YET.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

pub async fn get_settings_impl(state: &AppState) -> Settings {
    let map = state.reads.settings().await;
    Settings {
        theme: map
            .get(KEY_THEME)
            .and_then(|v| ThemeChoice::parse(v))
            .unwrap_or(ThemeChoice::Graphite),
        density: map
            .get(KEY_DENSITY)
            .and_then(|v| Density::parse(v))
            .unwrap_or(Density::Comfortable),
        isp_name: map.get(KEY_ISP_NAME).cloned().unwrap_or_default(),
    }
}

/// Queues a write, then waits until the writer has applied it so the next read
/// sees it.
pub(crate) async fn write_through(state: &AppState, write: impl FnOnce(&AppState)) {
    write(state);
    let writer = std::sync::Arc::clone(&state.writer);
    if let Err(e) = tokio::task::spawn_blocking(move || writer.flush()).await {
        tracing::warn!(error = %e, "store flush task failed");
    }
}

pub async fn set_theme_impl(state: &AppState, theme: ThemeChoice) {
    write_through(state, |s| s.writer.set_setting(KEY_THEME, theme.as_str())).await;
}

pub async fn set_density_impl(state: &AppState, density: Density) {
    write_through(state, |s| {
        s.writer.set_setting(KEY_DENSITY, density.as_str())
    })
    .await;
}

/// A provider name as stored: control and bidi characters removed, at most 60
/// characters (never cut inside a character), trimmed. Empty means unset.
fn clean_isp_name(name: &str) -> String {
    let cleaned = clean_name(name).unwrap_or_default();
    let capped: String = cleaned.chars().take(MAX_ISP_NAME_CHARS).collect();
    capped.trim().to_string()
}

/// Stores the provider name and returns what was stored; an empty result
/// clears it.
pub async fn set_isp_name_impl(state: &AppState, name: String) -> String {
    let stored = clean_isp_name(&name);
    write_through(state, |s| s.writer.set_setting(KEY_ISP_NAME, &stored)).await;
    stored
}

/// Refused as `HOME_NEEDS_ROUTER_ID` for a network identified only by its
/// gateway IP and adapter: that identity is not trustworthy enough to unlock
/// the extra checks.
pub async fn set_network_profile_impl(
    state: &AppState,
    network_id: &str,
    profile: Profile,
) -> Result<(), String> {
    let fallback = state
        .network_status()
        .is_some_and(|n| n.identity_fallback && n.network_id.as_deref() == Some(network_id));
    if fallback && profile == Profile::Home {
        return Err(HOME_NEEDS_ROUTER_ID.to_string());
    }
    write_through(state, |s| s.writer.set_profile(network_id, profile)).await;
    state.update_network_profile(network_id, profile);
    if profile == Profile::Home {
        state.devices.wake();
    }
    Ok(())
}

/// Called from the test's blocking thread after each finished step.
pub type ProgressSink = Arc<dyn Fn(Progress) + Send + Sync>;

/// Everything the right-now test needs once it runs on its own task, so it
/// finishes (and clears its slot) even if the caller goes away.
struct RightNow {
    reads: ReadPool,
    writer: Arc<StoreWriter>,
    runner: Arc<dyn LiveRunner>,
    /// `None` when the monitor reports no network (Wi-Fi off, cable out):
    /// the test still runs, without history, and stores nothing.
    network_id: Option<String>,
    /// The monitor's current network, checked again when the test ends.
    current: Arc<Mutex<Option<String>>>,
    /// A trace found by this test is not stored for a fallback-identity
    /// network, as the monitor does for incident traces.
    store_trace: bool,
    progress: ProgressSink,
}

impl RightNow {
    async fn run(self) -> Result<Diagnosis, String> {
        let (known_trace, peak) = match &self.network_id {
            Some(id) => tokio::join!(
                self.reads.known_trace(id),
                self.reads.peak_throughput_7d(id, system_clock()()),
            ),
            None => (None, None),
        };
        let runner = Arc::clone(&self.runner);
        let known = known_trace.clone();
        let progress = Arc::clone(&self.progress);
        let (verdict, new_trace) =
            tokio::task::spawn_blocking(move || runner.run(known, peak, &*progress))
                .await
                .map_err(|e| couldnt_run(e, "right-now test task failed"))?
                .map_err(|e| couldnt_run(e, "right-now test could not run"))?;
        // The interface may have changed under the test, so the trace may
        // describe another network: store it only if this one is still current.
        let store = self.store_trace && *lock(&self.current) == self.network_id;
        if let (true, Some(id), Some(t)) = (store, &self.network_id, &new_trace) {
            self.writer.record_trace(id, t.clone());
        }
        let to_ms = system_clock()();
        let from_ms = to_ms - RIGHT_NOW_SPAN_MS;
        let samples = match &self.network_id {
            Some(id) => self.reads.recent_window(id, to_ms, RIGHT_NOW_SPAN_MS).await,
            None => Vec::new(),
        };
        let chart = chart_from_samples(&samples, from_ms, to_ms, verdict.culprit);
        Ok(Diagnosis {
            verdict,
            incident: None,
            from_ms,
            to_ms,
            chart,
            trace: new_trace.or(known_trace),
        })
    }
}

/// Runs `start()` in the diagnosis slot: a call for the network under test
/// joins it; one for another network waits it out, then a fresh test starts.
/// A joiner's own `progress` sink is unused: the progress event is global.
async fn single_flight<F>(
    slot: &DiagnosisSlot,
    network_id: &str,
    start: impl FnOnce() -> F,
) -> Result<Diagnosis, String>
where
    F: std::future::Future<Output = Result<Diagnosis, String>> + Send + 'static,
{
    slot.run_keyed(network_id.to_string(), start).await
}

/// One test at a time: a call made while a test runs for the same network
/// waits for it and gets the same diagnosis. With no network the test still
/// runs (it is what says "your Wi-Fi" or "this PC isn't connected"); such
/// runs share the single-flight key `""`.
pub async fn run_diagnosis_impl(
    state: &AppState,
    progress: ProgressSink,
) -> Result<Diagnosis, String> {
    let network_id = state.current_network();
    // A fallback-identity network's traces are not stored.
    let store_trace = !state
        .network_status()
        .is_some_and(|n| n.identity_fallback && network_id.is_some() && n.network_id == network_id);
    let key = network_id.clone().unwrap_or_default();
    let job = RightNow {
        reads: state.reads.clone(),
        writer: Arc::clone(&state.writer),
        runner: Arc::clone(&state.runner),
        network_id,
        current: Arc::clone(&state.current_network),
        store_trace,
        progress,
    };
    single_flight(&state.diagnosis_run, &key, move || job.run()).await
}

pub async fn get_incident_diagnosis_impl(
    state: &AppState,
    incident_id: i64,
) -> Result<Diagnosis, String> {
    let id = require_network(state)?;
    state
        .reads
        .incident_diagnosis(&id, incident_id)
        .await
        .map_err(|e| match e {
            StoreError::NotFound => INCIDENT_GONE.to_string(),
            e => {
                tracing::warn!(error = %e, "incident diagnosis read failed");
                COULDNT_READ.to_string()
            }
        })
}

pub async fn list_incidents_impl(state: &AppState, limit: u32) -> Result<Vec<IncidentRow>, String> {
    let id = require_network(state)?;
    Ok(state
        .reads
        .recent_incidents(&id, limit.min(MAX_INCIDENTS))
        .await)
}

#[tauri::command]
pub async fn run_diagnosis(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Diagnosis, String> {
    let progress: ProgressSink = Arc::new(move |p| emit(&app, DiagnoseProgress(p)));
    run_diagnosis_impl(&state, progress).await
}

#[tauri::command]
pub async fn get_incident_diagnosis(
    state: State<'_, AppState>,
    incident_id: i64,
) -> Result<Diagnosis, String> {
    get_incident_diagnosis_impl(&state, incident_id).await
}

#[tauri::command]
pub async fn list_incidents(
    state: State<'_, AppState>,
    limit: u32,
) -> Result<Vec<IncidentRow>, String> {
    list_incidents_impl(&state, limit).await
}

#[tauri::command]
pub async fn get_overview(state: State<'_, AppState>, range: Range) -> Result<Overview, String> {
    get_overview_impl(&state, range).await
}

#[tauri::command]
pub async fn get_monitor_week(
    state: State<'_, AppState>,
    from_ms: i64,
    tz_offset_min: i32,
) -> Result<MonitorWeek, String> {
    get_monitor_week_impl(&state, from_ms, tz_offset_min).await
}

#[tauri::command]
pub async fn get_status(state: State<'_, AppState>) -> Result<Status, String> {
    Ok(get_status_impl(&state))
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> Result<Settings, String> {
    Ok(get_settings_impl(&state).await)
}

#[tauri::command]
pub async fn set_theme(state: State<'_, AppState>, theme: ThemeChoice) -> Result<(), String> {
    set_theme_impl(&state, theme).await;
    Ok(())
}

#[tauri::command]
pub async fn set_density(state: State<'_, AppState>, density: Density) -> Result<(), String> {
    set_density_impl(&state, density).await;
    Ok(())
}

#[tauri::command]
pub async fn set_isp_name(state: State<'_, AppState>, name: String) -> Result<String, String> {
    Ok(set_isp_name_impl(&state, name).await)
}

#[tauri::command]
pub async fn set_network_profile(
    state: State<'_, AppState>,
    network_id: String,
    profile: Profile,
) -> Result<(), String> {
    set_network_profile_impl(&state, &network_id, profile).await
}

/// Debug builds only: the next probe call panics, to exercise the supervisor.
#[cfg(debug_assertions)]
#[tauri::command]
pub async fn debug_panic_monitor(state: State<'_, AppState>) -> Result<(), String> {
    state
        .panic_flag
        .store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;

    use netscope_core::diagnose::{Confidence, Culprit, Verdict};
    use netscope_core::model::{Layer, LayerState, Sample, SampleKind};
    use netscope_core::net::isp::{HopRole, RouteTrace, TraceHop};
    use netscope_core::store::{open_store, IncidentOp, ReadPool, WriteBatch};

    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
        state: AppState,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("netscope.db");
        let (writer, _) = open_store(&path, 0).unwrap();
        let reads = ReadPool::open(&path).unwrap();
        let state = AppState::new(reads, Arc::new(writer));
        Fixture {
            _dir: dir,
            path,
            state,
        }
    }

    /// Two minutes of 5 s ticks ending now, for network "a".
    fn seed_two_minutes(state: &AppState, now_ms: i64) {
        let mut samples = Vec::new();
        for i in 0..24i64 {
            let ts_ms = now_ms - (24 - i) * 5_000;
            for kind in [
                SampleKind::Router,
                SampleKind::Isp,
                SampleKind::Internet,
                SampleKind::Dns,
            ] {
                samples.push(Sample {
                    network_id: "a".into(),
                    kind,
                    ts_ms,
                    value: Some(10.0),
                    ok: true,
                });
            }
        }
        state.writer.send(WriteBatch {
            samples,
            state: Some((
                "a".into(),
                now_ms,
                [(SampleKind::Router, LayerState::Ok)].into_iter().collect(),
            )),
            incidents: Vec::new(),
            network_seen: Some(("a".into(), "Home Wi-Fi".into(), now_ms)),
        });
        state.writer.flush();
    }

    #[tokio::test]
    async fn get_overview_returns_six_layers_for_current_network() {
        let fx = fixture();
        seed_two_minutes(&fx.state, system_clock()());
        assert!(get_overview_impl(&fx.state, Range::H1).await.is_err());
        fx.state.set_current_network(Some("a".into()));
        let o = get_overview_impl(&fx.state, Range::H1).await.unwrap();
        assert_eq!(o.network_id, "a");
        assert_eq!(o.layers.len(), 6);
    }

    #[tokio::test]
    async fn overview_of_a_network_not_written_yet_is_waiting_not_an_error() {
        // NetworkChanged arrives before the network's first batch is stored.
        let fx = fixture();
        fx.state.set_current_network(Some("fresh".into()));
        let err = get_overview_impl(&fx.state, Range::H1).await.unwrap_err();
        assert_eq!(err, NO_NETWORK_YET);
    }

    #[tokio::test]
    async fn settings_default_to_graphite_comfortable_and_persist() {
        let fx = fixture();
        let s = get_settings_impl(&fx.state).await;
        assert_eq!(s.theme, ThemeChoice::Graphite);
        assert_eq!(s.density, Density::Comfortable);

        set_theme_impl(&fx.state, ThemeChoice::Dusk).await;
        set_density_impl(&fx.state, Density::Compact).await;
        let reopened = AppState::new(
            ReadPool::open(&fx.path).unwrap(),
            Arc::clone(&fx.state.writer),
        );
        let s = get_settings_impl(&reopened).await;
        assert_eq!(s.theme, ThemeChoice::Dusk);
        assert_eq!(s.density, Density::Compact);
    }

    #[tokio::test]
    async fn isp_name_is_trimmed_cleaned_and_capped() {
        let fx = fixture();
        let stored = set_isp_name_impl(&fx.state, "  Acme\u{202E} Fibre  ".into()).await;
        assert_eq!(stored, "Acme Fibre");
        assert_eq!(get_settings_impl(&fx.state).await.isp_name, "Acme Fibre");
        let long = set_isp_name_impl(&fx.state, "x".repeat(200)).await;
        assert_eq!(long.chars().count(), 60);
        assert_eq!(get_settings_impl(&fx.state).await.isp_name, long);
        // Counted in characters: a multi-byte name is never cut inside one.
        let wide = set_isp_name_impl(&fx.state, "é".repeat(100)).await;
        assert_eq!(wide, "é".repeat(60));
        // The cap can end on a space; it is trimmed again.
        let name = format!("{} tail", "a".repeat(59));
        assert_eq!(set_isp_name_impl(&fx.state, name).await, "a".repeat(59));
    }

    #[tokio::test]
    async fn isp_name_reaches_the_report_and_empty_clears_it() {
        let fx = fixture();
        assert_eq!(get_settings_impl(&fx.state).await.isp_name, "");
        seed_two_minutes(&fx.state, system_clock()());
        fx.state.set_current_network(Some("a".into()));
        let req = || netscope_core::report::ReportRequest {
            period: netscope_core::report::ReportPeriod::Days7,
            tz_offset_min: 99_999,
        };
        let r = crate::reports::get_isp_report_impl(&fx.state, req())
            .await
            .unwrap();
        assert_eq!(r.meta.provider, None);
        assert_eq!(r.meta.network_label, "Home Wi-Fi");
        assert_eq!(r.meta.tz_offset_min, 840, "offset clamped");
        set_isp_name_impl(&fx.state, " Acme Fibre ".into()).await;
        let r = crate::reports::get_isp_report_impl(&fx.state, req())
            .await
            .unwrap();
        assert_eq!(r.meta.provider.as_deref(), Some("Acme Fibre"));
        assert_eq!(set_isp_name_impl(&fx.state, " \u{202E} ".into()).await, "");
        assert_eq!(get_settings_impl(&fx.state).await.isp_name, "");
        let r = crate::reports::get_isp_report_impl(&fx.state, req())
            .await
            .unwrap();
        assert_eq!(r.meta.provider, None);
    }

    #[tokio::test]
    async fn get_status_reports_health_and_last_network() {
        let fx = fixture();
        // Before anything has been reported: monitor not up yet, store fine, no network.
        let s = get_status_impl(&fx.state);
        assert_eq!(
            s.monitor,
            MonitorHealth::Paused {
                reason: "starting".into()
            }
        );
        assert_eq!(s.store, StoreHealth::Ok);
        assert_eq!(s.network, None);
        assert_eq!(s.recovered_from, None);

        let (_tx, rx) = tokio::sync::watch::channel(MonitorHealth::Running);
        fx.state.set_monitor_health(rx);
        let payload = NetworkChanged {
            network_id: Some("a".into()),
            label: "Home Wi-Fi".into(),
            profile: Profile::Unknown,
            vpn: true,
            identity_fallback: false,
        };
        fx.state.set_network_status(payload.clone());
        let s = get_status_impl(&fx.state);
        assert_eq!(s.monitor, MonitorHealth::Running);
        assert_eq!(s.network, Some(payload));

        fx.state
            .set_recovered_from(Some(r"C:\data\netscope.db.corrupt-20261214-090000".into()));
        assert_eq!(
            get_status_impl(&fx.state).recovered_from.as_deref(),
            Some(r"C:\data\netscope.db.corrupt-20261214-090000")
        );

        // Setting a profile keeps the cached payload current.
        set_network_profile_impl(&fx.state, "a", Profile::Home)
            .await
            .unwrap();
        let s = get_status_impl(&fx.state);
        assert_eq!(s.network.unwrap().profile, Profile::Home);
    }

    #[tokio::test]
    async fn set_network_profile_updates_profile() {
        let fx = fixture();
        seed_two_minutes(&fx.state, system_clock()());
        fx.state.set_current_network(Some("a".into()));
        let before = get_overview_impl(&fx.state, Range::H1).await.unwrap();
        assert_eq!(before.profile, Profile::Unknown);
        set_network_profile_impl(&fx.state, "a", Profile::Home)
            .await
            .unwrap();
        let after = get_overview_impl(&fx.state, Range::H1).await.unwrap();
        assert_eq!(after.profile, Profile::Home);
    }

    #[tokio::test]
    async fn home_is_refused_for_a_fallback_identity_network() {
        let fx = fixture();
        seed_two_minutes(&fx.state, system_clock()());
        fx.state.set_network_status(NetworkChanged {
            network_id: Some("a".into()),
            label: "Network".into(),
            profile: Profile::Unknown,
            vpn: true,
            identity_fallback: true,
        });
        fx.state.set_current_network(Some("a".into()));
        let err = set_network_profile_impl(&fx.state, "a", Profile::Home)
            .await
            .unwrap_err();
        assert_eq!(err, HOME_NEEDS_ROUTER_ID);
        let o = get_overview_impl(&fx.state, Range::H1).await.unwrap();
        assert_eq!(o.profile, Profile::Unknown, "nothing was stored");
        assert_eq!(fx.state.network_status().unwrap().profile, Profile::Unknown);
        // Not mine is still allowed, and Home on another network is unaffected.
        set_network_profile_impl(&fx.state, "a", Profile::NotMine)
            .await
            .unwrap();
        set_network_profile_impl(&fx.state, "b", Profile::Home)
            .await
            .unwrap();
        let o = get_overview_impl(&fx.state, Range::H1).await.unwrap();
        assert_eq!(o.profile, Profile::NotMine);
    }

    fn verdict(culprit: Culprit) -> Verdict {
        Verdict {
            culprit,
            confidence: Confidence::High,
            badge: "badge".into(),
            headline: "headline".into(),
            detail: "detail".into(),
            layers: Vec::new(),
        }
    }

    fn trace() -> RouteTrace {
        RouteTrace {
            ts_ms: 1234,
            hops: vec![TraceHop {
                ttl: 1,
                addr: Some("192.168.0.1".into()),
                rtt_ms: Some(2.0),
                loss_pct: None,
                role: HopRole::Router,
            }],
        }
    }

    /// Counts its runs; blocks each until `release` is sent when gated.
    struct FakeRunner {
        runs: AtomicU32,
        new_trace: Option<RouteTrace>,
        gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        seen_known: Mutex<Vec<Option<RouteTrace>>>,
        /// What the next runs do: 0 succeed, 1 return an error, 2 panic.
        mode: AtomicU32,
    }

    impl FakeRunner {
        fn new(new_trace: Option<RouteTrace>) -> Arc<Self> {
            Arc::new(Self {
                runs: AtomicU32::new(0),
                new_trace,
                gate: Mutex::new(None),
                seen_known: Mutex::new(Vec::new()),
                mode: AtomicU32::new(0),
            })
        }

        fn gated(new_trace: Option<RouteTrace>) -> (Arc<Self>, std::sync::mpsc::Sender<()>) {
            let (tx, rx) = std::sync::mpsc::channel();
            let r = Self::new(new_trace);
            *r.gate.lock().unwrap() = Some(rx);
            (r, tx)
        }
    }

    impl LiveRunner for FakeRunner {
        fn run(
            &self,
            known_trace: Option<RouteTrace>,
            _peak: Option<f64>,
            on_progress: &(dyn Fn(Progress) + Sync),
        ) -> Result<(Verdict, Option<RouteTrace>), String> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            self.seen_known.lock().unwrap().push(known_trace);
            on_progress(Progress {
                done: 1,
                total: 6,
                step: Layer::Pc,
            });
            if let Some(rx) = self.gate.lock().unwrap().as_ref() {
                let _ = rx.recv();
            }
            match self.mode.load(Ordering::SeqCst) {
                1 => Err("probe socket exploded: os error 10013".into()),
                2 => panic!("fake runner panic"),
                _ => Ok((verdict(Culprit::Router), self.new_trace.clone())),
            }
        }
    }

    fn no_progress() -> ProgressSink {
        Arc::new(|_| {})
    }

    fn open_incident_op(start_ms: i64) -> IncidentOp {
        IncidentOp::Open {
            network_id: "a".into(),
            start_ms,
            worst: SampleKind::Router,
            vpn: false,
        }
    }

    #[tokio::test]
    async fn get_incident_diagnosis_returns_the_stored_incident() {
        let fx = fixture();
        let now_ms = system_clock()();
        seed_two_minutes(&fx.state, now_ms);
        fx.state.writer.send(WriteBatch {
            incidents: vec![open_incident_op(now_ms - 60_000)],
            ..Default::default()
        });
        fx.state.writer.flush();
        assert_eq!(
            get_incident_diagnosis_impl(&fx.state, 1).await.unwrap_err(),
            NO_NETWORK_YET
        );
        fx.state.set_current_network(Some("a".into()));
        let id = list_incidents_impl(&fx.state, 5).await.unwrap()[0].id;
        let d = get_incident_diagnosis_impl(&fx.state, id).await.unwrap();
        assert_eq!(d.incident.unwrap().id, id);
        assert_eq!(d.chart.first_values.len(), 24);
        assert_eq!(
            get_incident_diagnosis_impl(&fx.state, id + 99)
                .await
                .unwrap_err(),
            INCIDENT_GONE
        );
    }

    #[tokio::test]
    async fn list_incidents_caps_the_limit_at_50() {
        let fx = fixture();
        let now_ms = system_clock()();
        seed_two_minutes(&fx.state, now_ms);
        let ops = (0..60)
            .flat_map(|i| {
                [
                    open_incident_op(now_ms - 3_600_000 + i * 10_000),
                    IncidentOp::Close {
                        network_id: "a".into(),
                        end_ms: now_ms - 3_600_000 + i * 10_000 + 5_000,
                        reason: netscope_core::monitor::detector::CloseReason::Recovered,
                    },
                ]
            })
            .collect();
        fx.state.writer.send(WriteBatch {
            incidents: ops,
            ..Default::default()
        });
        fx.state.writer.flush();
        fx.state.set_current_network(Some("a".into()));
        assert_eq!(list_incidents_impl(&fx.state, 500).await.unwrap().len(), 50);
        assert_eq!(list_incidents_impl(&fx.state, 3).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn run_diagnosis_returns_verdict_chart_and_trace() {
        let mut fx = fixture();
        let runner = FakeRunner::new(Some(trace()));
        fx.state.runner = runner.clone();
        seed_two_minutes(&fx.state, system_clock()());
        fx.state.set_current_network(Some("a".into()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink: ProgressSink = {
            let seen = Arc::clone(&seen);
            Arc::new(move |p| seen.lock().unwrap().push(p.done))
        };
        let d = run_diagnosis_impl(&fx.state, sink).await.unwrap();
        assert_eq!(d.verdict.culprit, Culprit::Router);
        assert_eq!(d.incident, None);
        assert_eq!(d.to_ms - d.from_ms, 24 * 60_000);
        assert_eq!(d.chart.first, SampleKind::Router);
        assert_eq!(d.chart.second, SampleKind::Internet);
        assert_eq!(d.chart.first_values.len(), 24);
        assert!(d.chart.first_values.iter().flatten().all(|v| *v == 10.0));
        assert!(d.chart.first_values.iter().any(|v| v.is_some()));
        assert_eq!(d.trace, Some(trace()));
        assert_eq!(*seen.lock().unwrap(), vec![1]);
        // The new trace was stored for next time.
        fx.state.writer.flush();
        assert_eq!(fx.state.reads.known_trace("a").await, Some(trace()));
    }

    #[tokio::test]
    async fn a_fallback_network_runs_but_stores_no_trace() {
        let mut fx = fixture();
        fx.state.runner = FakeRunner::new(Some(trace()));
        seed_two_minutes(&fx.state, system_clock()());
        fx.state.set_network_status(NetworkChanged {
            network_id: Some("a".into()),
            label: "Network".into(),
            profile: Profile::Unknown,
            vpn: false,
            identity_fallback: true,
        });
        fx.state.set_current_network(Some("a".into()));
        let d = run_diagnosis_impl(&fx.state, no_progress()).await.unwrap();
        assert_eq!(d.trace, Some(trace()));
        fx.state.writer.flush();
        assert_eq!(fx.state.reads.known_trace("a").await, None);
    }

    #[tokio::test]
    async fn a_known_trace_is_passed_in_and_returned_when_none_is_new() {
        let mut fx = fixture();
        let runner = FakeRunner::new(None);
        fx.state.runner = runner.clone();
        seed_two_minutes(&fx.state, system_clock()());
        fx.state.writer.record_trace("a", trace());
        fx.state.writer.flush();
        fx.state.set_current_network(Some("a".into()));
        let d = run_diagnosis_impl(&fx.state, no_progress()).await.unwrap();
        assert_eq!(d.trace, Some(trace()));
        assert_eq!(*runner.seen_known.lock().unwrap(), vec![Some(trace())]);
    }

    #[tokio::test]
    async fn the_newest_trace_with_a_provider_hop_is_passed_in() {
        // I1: an incident trace that saw nothing past the router must not
        // hide the provider hop a discovery trace found earlier.
        let mut fx = fixture();
        let runner = FakeRunner::new(None);
        fx.state.runner = runner.clone();
        seed_two_minutes(&fx.state, system_clock()());
        let mut with_provider = trace();
        with_provider.hops.push(TraceHop {
            ttl: 2,
            addr: Some("203.0.113.9".into()),
            rtt_ms: Some(5.0),
            loss_pct: None,
            role: HopRole::Provider,
        });
        let mut incident = trace();
        incident.ts_ms = with_provider.ts_ms + 1000;
        incident.hops[0].loss_pct = Some(0.0);
        fx.state.writer.record_trace("a", with_provider.clone());
        fx.state.writer.record_trace("a", incident);
        fx.state.writer.flush();
        fx.state.set_current_network(Some("a".into()));
        run_diagnosis_impl(&fx.state, no_progress()).await.unwrap();
        assert_eq!(
            *runner.seen_known.lock().unwrap(),
            vec![Some(with_provider)]
        );
    }

    const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

    async fn until_runs(runner: &FakeRunner, n: u32) {
        tokio::time::timeout(WAIT, async {
            while runner.runs.load(Ordering::SeqCst) < n {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the runner was invoked");
    }

    #[tokio::test]
    async fn second_run_joins_the_running_test() {
        let mut fx = fixture();
        let (runner, release) = FakeRunner::gated(None);
        fx.state.runner = runner.clone();
        seed_two_minutes(&fx.state, system_clock()());
        fx.state.set_current_network(Some("a".into()));
        let state = Arc::new(fx.state);

        let first = tokio::spawn({
            let state = Arc::clone(&state);
            async move { run_diagnosis_impl(&state, no_progress()).await }
        });
        until_runs(&runner, 1).await;
        let second = tokio::spawn({
            let state = Arc::clone(&state);
            async move { run_diagnosis_impl(&state, no_progress()).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        release.send(()).unwrap();
        let (a, b) = tokio::time::timeout(WAIT, async {
            (
                first.await.unwrap().unwrap(),
                second.await.unwrap().unwrap(),
            )
        })
        .await
        .expect("both callers finish");
        assert_eq!(a, b);
        assert_eq!(runner.runs.load(Ordering::SeqCst), 1);

        // Finished: the next call is a fresh run.
        release.send(()).unwrap();
        tokio::time::timeout(WAIT, run_diagnosis_impl(&state, no_progress()))
            .await
            .expect("fresh run finishes")
            .unwrap();
        assert_eq!(runner.runs.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_failing_or_panicking_runner_gives_a_plain_error_and_the_next_call_runs_fresh() {
        let mut fx = fixture();
        let runner = FakeRunner::new(None);
        fx.state.runner = runner.clone();
        seed_two_minutes(&fx.state, system_clock()());
        fx.state.set_current_network(Some("a".into()));
        for (mode, expected_runs) in [(1, 1), (2, 2)] {
            runner.mode.store(mode, Ordering::SeqCst);
            let err = tokio::time::timeout(WAIT, run_diagnosis_impl(&fx.state, no_progress()))
                .await
                .expect("the caller is not left hanging")
                .unwrap_err();
            assert_eq!(err, COULDNT_RUN);
            assert_eq!(runner.runs.load(Ordering::SeqCst), expected_runs);
        }
        runner.mode.store(0, Ordering::SeqCst);
        let d = tokio::time::timeout(WAIT, run_diagnosis_impl(&fx.state, no_progress()))
            .await
            .expect("a fresh run finishes")
            .unwrap();
        assert_eq!(d.verdict.culprit, Culprit::Router);
        assert_eq!(runner.runs.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_panic_in_the_async_job_does_not_wedge_the_slot() {
        let slot = DiagnosisSlot::new(COULDNT_RUN, "right-now test task failed");
        let err = tokio::time::timeout(
            WAIT,
            single_flight(&slot, "a", || async {
                if true {
                    panic!("async part panicked");
                }
                Err::<Diagnosis, String>(String::new())
            }),
        )
        .await
        .expect("the caller is not left hanging")
        .unwrap_err();
        assert_eq!(err, COULDNT_RUN);
        assert!(slot.is_idle(), "slot cleared");
        // The next call starts a fresh run and its error is its own.
        let next = tokio::time::timeout(
            WAIT,
            single_flight(&slot, "a", || async { Err("fresh".to_string()) }),
        )
        .await
        .expect("fresh run finishes");
        assert_eq!(next.unwrap_err(), "fresh");
    }

    #[tokio::test]
    async fn a_call_for_another_network_waits_then_runs_fresh() {
        let mut fx = fixture();
        let (runner, release) = FakeRunner::gated(None);
        fx.state.runner = runner.clone();
        seed_two_minutes(&fx.state, system_clock()());
        let b_trace = trace();
        fx.state.writer.record_trace("b", b_trace.clone());
        fx.state.writer.flush();
        fx.state.set_current_network(Some("a".into()));
        let state = Arc::new(fx.state);

        let first = tokio::spawn({
            let state = Arc::clone(&state);
            async move { run_diagnosis_impl(&state, no_progress()).await }
        });
        until_runs(&runner, 1).await;
        state.set_current_network(Some("b".into()));
        let second = tokio::spawn({
            let state = Arc::clone(&state);
            async move { run_diagnosis_impl(&state, no_progress()).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(runner.runs.load(Ordering::SeqCst), 1, "B did not join A");
        release.send(()).unwrap();
        until_runs(&runner, 2).await;
        release.send(()).unwrap();
        tokio::time::timeout(WAIT, async {
            first.await.unwrap().unwrap();
            second.await.unwrap().unwrap();
        })
        .await
        .expect("both finish");
        // A ran with no known trace; B's own saved trace went to its run.
        assert_eq!(
            *runner.seen_known.lock().unwrap(),
            vec![None, Some(b_trace)]
        );
    }

    #[tokio::test]
    async fn an_unknown_incident_says_it_is_no_longer_available() {
        let fx = fixture();
        fx.state.set_current_network(Some("a".into()));
        assert_eq!(
            get_incident_diagnosis_impl(&fx.state, 42)
                .await
                .unwrap_err(),
            INCIDENT_GONE
        );
    }

    #[tokio::test]
    async fn run_diagnosis_with_no_network_calls_the_runner() {
        // C1: Wi-Fi off or a cable out is exactly when there is no network;
        // the right-now test is what says so.
        let mut fx = fixture();
        let runner = FakeRunner::new(Some(trace()));
        fx.state.runner = runner.clone();
        let d = run_diagnosis_impl(&fx.state, no_progress()).await.unwrap();
        assert_eq!(d.verdict.culprit, Culprit::Router);
        assert_eq!(runner.runs.load(Ordering::SeqCst), 1);
        assert_eq!(*runner.seen_known.lock().unwrap(), vec![None]);
        assert_eq!(d.incident, None);
        assert_eq!(d.chart.first_values.len(), 24);
        assert!(
            d.chart.first_values.iter().all(Option::is_none),
            "empty chart"
        );
        assert!(d.chart.second_values.iter().all(Option::is_none));
        fx.state.writer.flush();
        assert_eq!(
            fx.state.reads.known_trace("").await,
            None,
            "no trace stored"
        );
    }

    #[tokio::test]
    async fn helpers_give_the_ui_text() {
        let fx = fixture();
        assert_eq!(require_network(&fx.state).unwrap_err(), NO_NETWORK_YET);
        fx.state.set_current_network(Some("a".into()));
        assert_eq!(require_network(&fx.state).unwrap(), "a");
        assert_eq!(couldnt_run("os error 10013", "probe failed"), COULDNT_RUN);
    }

    #[test]
    fn monitor_window_clamps_the_offset_and_bounds_the_start() {
        let now = 10_000_000_000_000;
        let day = 24 * HOUR_MS;
        assert_eq!(
            monitor_window(now - 6 * day, 99_999, now),
            (now - 6 * day, 840)
        );
        assert_eq!(monitor_window(now - 6 * day, -99_999, now).1, -840);
        assert_eq!(monitor_window(now - 6 * day, 330, now).1, 330);
        // The 8-day edge is kept; one millisecond older is reset.
        assert_eq!(monitor_window(now - 8 * day, 0, now).0, now - 8 * day);
        assert_eq!(monitor_window(now - 8 * day - 1, 0, now).0, now - WEEK_MS);
        assert_eq!(monitor_window(now + 1, 0, now).0, now - WEEK_MS);
        assert_eq!(monitor_window(now, 0, now).0, now);
    }

    #[tokio::test]
    async fn monitor_week_without_a_network_says_no_network_yet() {
        let fx = fixture();
        assert_eq!(
            get_monitor_week_impl(&fx.state, system_clock()(), 0)
                .await
                .unwrap_err(),
            NO_NETWORK_YET
        );
        // A network announced before its first batch is written is the same wait.
        fx.state.set_current_network(Some("unwritten".into()));
        assert_eq!(
            get_monitor_week_impl(&fx.state, system_clock()(), 0)
                .await
                .unwrap_err(),
            NO_NETWORK_YET
        );
    }

    #[tokio::test]
    async fn monitor_week_clamps_a_stale_window_to_the_last_168_hours() {
        let fx = fixture();
        let now_ms = system_clock()();
        seed_two_minutes(&fx.state, now_ms);
        fx.state.set_current_network(Some("a".into()));
        let day = 24 * HOUR_MS;
        // Within 8 days: used as sent.
        let from = now_ms - 6 * day;
        let ok = get_monitor_week_impl(&fx.state, from, 60).await.unwrap();
        assert_eq!(ok.from_ms, from);
        assert_eq!(ok.cells.len(), 168);
        // Older than 8 days, or in the future: the last 168 hours.
        for bad in [now_ms - 30 * day, now_ms + day] {
            let w = get_monitor_week_impl(&fx.state, bad, 99_999).await.unwrap();
            assert!((now_ms - WEEK_MS - w.from_ms).abs() < 60_000);
            assert_eq!(w.cells.len(), 168);
        }
    }

    #[tokio::test]
    async fn incident_reads_with_no_network_still_say_no_network_yet() {
        let fx = fixture();
        assert_eq!(
            get_incident_diagnosis_impl(&fx.state, 1).await.unwrap_err(),
            NO_NETWORK_YET
        );
        assert_eq!(
            list_incidents_impl(&fx.state, 10).await.unwrap_err(),
            NO_NETWORK_YET
        );
    }

    #[tokio::test]
    async fn a_trace_from_a_run_that_outlived_its_network_is_not_stored() {
        // Minor 10: the network changed while the test ran, so the trace may
        // describe the new one; it is not stored under either.
        let mut fx = fixture();
        let (runner, release) = FakeRunner::gated(Some(trace()));
        fx.state.runner = runner.clone();
        seed_two_minutes(&fx.state, system_clock()());
        fx.state.set_current_network(Some("a".into()));
        let state = Arc::new(fx.state);
        let run = tokio::spawn({
            let state = Arc::clone(&state);
            async move { run_diagnosis_impl(&state, no_progress()).await }
        });
        until_runs(&runner, 1).await;
        state.set_current_network(Some("b".into()));
        release.send(()).unwrap();
        tokio::time::timeout(WAIT, run)
            .await
            .expect("finishes")
            .unwrap()
            .unwrap();
        state.writer.flush();
        assert_eq!(state.reads.known_trace("a").await, None);
        assert_eq!(state.reads.known_trace("b").await, None);
    }
}
