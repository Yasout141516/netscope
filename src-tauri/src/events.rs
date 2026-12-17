//! Typed events to the UI, and the forwarder from `MonitorEvent`.

use netscope_core::diagnose::live::Progress;
use netscope_core::model::{MonitorHealth, Profile, SampleKind};
use netscope_core::monitor::{DetectorEvent, MonitorEvent, TickSummary};
use netscope_core::store::StoreHealth;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;
use tauri_specta::Event;
use tokio::sync::{mpsc, watch};

use crate::state::AppState;

// The wrapper names set the wire names (kebab-case): `monitor-tick` and so on.

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct MonitorTick(pub TickSummary);

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "monitor-health")]
pub struct MonitorHealthChanged(pub MonitorHealth);

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "store-health")]
pub struct StoreHealthChanged(pub StoreHealth);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type, Event)]
pub struct NetworkChanged {
    pub network_id: Option<String>,
    pub label: String,
    pub profile: Profile,
    pub vpn: bool,
    /// NetScope could not read this network's router address, so the network
    /// is identified by its gateway IP and adapter. It cannot be marked Home.
    pub identity_fallback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct Incident(pub DetectorEvent);

/// Progress of a right-now test: one event per finished step.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "diagnose-progress")]
pub struct DiagnoseProgress(pub Progress);

const STORM_TOAST: &str =
    "NetScope's monitor keeps restarting. Logs are in %LOCALAPPDATA%\\NetScope\\logs.";

fn layer_word(kind: SampleKind) -> &'static str {
    match kind {
        SampleKind::WifiRssi => "wi-fi",
        other => other.as_str(),
    }
}

/// The toast text for an event, if it deserves one.
pub fn toast_for(event: &MonitorEvent) -> Option<String> {
    match event {
        MonitorEvent::RestartStorm { .. } => Some(STORM_TOAST.to_string()),
        MonitorEvent::Detector(DetectorEvent::IncidentOpened { worst, .. }) => Some(format!(
            "Your internet is having trouble ({}). NetScope is recording it.",
            layer_word(*worst)
        )),
        _ => None,
    }
}

pub(crate) fn toast(app: &AppHandle, body: &str) {
    if let Err(e) = app
        .notification()
        .builder()
        .title("NetScope")
        .body(body)
        .show()
    {
        tracing::warn!(error = %e, "could not show notification");
    }
}

pub fn emit<E: Event + Serialize>(app: &AppHandle, event: E) {
    if let Err(e) = event.emit(app) {
        tracing::warn!(error = %e, event = E::NAME, "emit failed");
    }
}

/// Handles one monitor event: updates state, emits to the UI, shows toasts.
async fn handle(app: &AppHandle, state: &AppState, event: MonitorEvent) {
    if let Some(body) = toast_for(&event) {
        toast(app, &body);
    }
    match event {
        MonitorEvent::Tick(t) => {
            state.set_current_network(Some(t.network_id.clone()));
            emit(app, MonitorTick(t));
        }
        MonitorEvent::Detector(d) => emit(app, Incident(d)),
        MonitorEvent::NetworkChanged {
            network_id,
            label,
            vpn,
            identity_fallback,
        } => {
            state.set_current_network(network_id.clone());
            let profile = match &network_id {
                Some(id) => state
                    .reads
                    .network(id)
                    .await
                    .map_or(Profile::Unknown, |(_, p)| p),
                None => Profile::Unknown,
            };
            let payload = NetworkChanged {
                network_id,
                label,
                profile,
                vpn,
                identity_fallback,
            };
            state.set_network_status(payload.clone());
            emit(app, payload);
            state.devices.wake();
        }
        MonitorEvent::NoNetwork => {
            state.set_current_network(None);
            let payload = NetworkChanged {
                network_id: None,
                label: "No network".to_string(),
                profile: Profile::Unknown,
                vpn: false,
                identity_fallback: false,
            };
            state.set_network_status(payload.clone());
            emit(app, payload);
        }
        MonitorEvent::RestartStorm { .. } => {}
    }
}

/// Runs until the monitor's event channel closes.
pub async fn forward_events(app: AppHandle, mut rx: mpsc::Receiver<MonitorEvent>) {
    while let Some(event) = rx.recv().await {
        let state = app.state::<AppState>();
        handle(&app, &state, event).await;
    }
}

/// Emits the current value, then every change.
pub async fn forward_watch<T, E>(
    app: AppHandle,
    mut rx: watch::Receiver<T>,
    wrap: impl Fn(T) -> E + Send + 'static,
) where
    T: Clone + Send + Sync + 'static,
    E: Event + Serialize,
{
    loop {
        let value = rx.borrow_and_update().clone();
        emit(&app, wrap(value));
        if rx.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storm_toast_copy_is_exact() {
        assert_eq!(
            toast_for(&MonitorEvent::RestartStorm { count: 3 }).as_deref(),
            Some(
                "NetScope's monitor keeps restarting. Logs are in %LOCALAPPDATA%\\NetScope\\logs."
            )
        );
    }

    #[test]
    fn incident_toast_names_the_layer_in_lowercase() {
        let e = MonitorEvent::Detector(DetectorEvent::IncidentOpened {
            start_ms: 0,
            worst: SampleKind::Router,
        });
        assert_eq!(
            toast_for(&e).as_deref(),
            Some("Your internet is having trouble (router). NetScope is recording it.")
        );
    }

    #[test]
    fn other_events_do_not_toast() {
        assert_eq!(toast_for(&MonitorEvent::NoNetwork), None);
    }
}
