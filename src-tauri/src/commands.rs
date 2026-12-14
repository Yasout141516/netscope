//! IPC commands. Each `#[tauri::command]` is a thin wrapper over a plain async
//! `*_impl` function so tests can drive the logic without a Tauri runtime.

use netscope_core::model::{MonitorHealth, Profile, Range};
use netscope_core::monitor::system_clock;
use netscope_core::store::{Overview, StoreError, StoreHealth};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::State;

use crate::events::NetworkChanged;
use crate::state::AppState;

const KEY_THEME: &str = "theme";
/// The UI treats this error text as "waiting for the first reading".
pub const NO_NETWORK_YET: &str = "No network yet";
/// Why Home was refused for a network without a readable router address.
pub const HOME_NEEDS_ROUTER_ID: &str =
    "NetScope can't identify this network's router, so it can't be treated as home.";
const KEY_DENSITY: &str = "density";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub density: Density,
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

pub async fn get_overview_impl(state: &AppState, range: Range) -> Result<Overview, String> {
    let Some(id) = state.current_network() else {
        return Err(NO_NETWORK_YET.to_string());
    };
    let now_ms = system_clock()();
    match state.reads.overview(&id, range, now_ms).await {
        Ok(o) => Ok(o),
        // A new network is announced before its first batch is written.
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
    }
}

/// Queues a write, then waits until the writer has applied it so the next read
/// sees it.
async fn write_through(state: &AppState, write: impl FnOnce(&AppState)) {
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
    Ok(())
}

#[tauri::command]
pub async fn get_overview(state: State<'_, AppState>, range: Range) -> Result<Overview, String> {
    get_overview_impl(&state, range).await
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

    use netscope_core::model::{LayerState, Sample, SampleKind};
    use netscope_core::store::{open_store, ReadPool, WriteBatch};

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
}
