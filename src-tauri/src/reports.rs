//! The ISP report and the device inventory: reads for the Reports screen.
//!
//! Logs carry counts, durations and error codes only, never the provider name,
//! device names or file paths.

use netscope_core::model::Profile;
use netscope_core::monitor::system_clock;
use netscope_core::report::{IspReport, ReportRequest};
use netscope_core::store::{DeviceList, StoreError};

use crate::commands::{
    require_network, COULDNT_READ, KEY_ISP_NAME, MAX_TZ_OFFSET_MIN, NO_NETWORK_YET,
};
use crate::state::AppState;

const COULDNT_READ_DEVICES: &str = "Couldn't read devices.";
pub const INVENTORY_NOT_HOME: &str = "Inventory is available on networks you've marked as home.";

/// The ISP report for the current network. `tz_offset_min` is clamped to
/// ±840. The provider's name is included only when one is set.
pub async fn get_isp_report_impl(
    state: &AppState,
    mut req: ReportRequest,
) -> Result<IspReport, String> {
    let id = require_network(state)?;
    req.tz_offset_min = req
        .tz_offset_min
        .clamp(-MAX_TZ_OFFSET_MIN, MAX_TZ_OFFSET_MIN);
    let provider = state
        .reads
        .settings()
        .await
        .remove(KEY_ISP_NAME)
        .filter(|n| !n.is_empty());
    match state
        .reads
        .isp_report(&id, req, provider, system_clock()())
        .await
    {
        Ok(r) => Ok(r),
        // A new network is announced before its first batch is written.
        Err(StoreError::NotFound) => Err(NO_NETWORK_YET.to_string()),
        Err(e) => {
            tracing::warn!(error = %e, "report read failed");
            Err(COULDNT_READ.to_string())
        }
    }
}

/// The device list for the current network, only while it is marked Home.
pub async fn get_inventory_impl(state: &AppState) -> Result<DeviceList, String> {
    let id = require_network(state)?;
    // The same status the devices gate reads.
    let home = state.network_status().is_some_and(|n| {
        n.network_id.as_deref() == Some(id.as_str()) && n.profile == Profile::Home
    });
    if !home {
        return Err(INVENTORY_NOT_HOME.to_string());
    }
    // The gated id, not whatever is current by now.
    state
        .reads
        .devices(&id, system_clock()())
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "device read failed");
            COULDNT_READ_DEVICES.to_string()
        })
}

#[tauri::command]
pub async fn get_isp_report(
    state: tauri::State<'_, AppState>,
    req: ReportRequest,
) -> Result<IspReport, String> {
    get_isp_report_impl(&state, req).await
}

#[tauri::command]
pub async fn get_inventory(state: tauri::State<'_, AppState>) -> Result<DeviceList, String> {
    get_inventory_impl(&state).await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use netscope_core::store::{open_store, ReadPool};

    use super::*;
    use crate::events::NetworkChanged;

    fn state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("netscope.db");
        let (writer, _) = open_store(&path, 0).unwrap();
        let state = AppState::new(ReadPool::open(&path).unwrap(), Arc::new(writer));
        (dir, state)
    }

    fn status(id: &str, profile: Profile) -> NetworkChanged {
        NetworkChanged {
            network_id: Some(id.into()),
            label: "Home Wi-Fi".into(),
            profile,
            vpn: false,
            identity_fallback: false,
        }
    }

    #[tokio::test]
    async fn inventory_is_refused_on_a_network_that_is_not_home() {
        let (_dir, state) = state();
        assert_eq!(
            get_inventory_impl(&state).await.unwrap_err(),
            NO_NETWORK_YET
        );
        state.set_current_network(Some("a".into()));
        // No status yet, a status of another network, and every other profile.
        assert_eq!(
            get_inventory_impl(&state).await.unwrap_err(),
            INVENTORY_NOT_HOME
        );
        state.set_network_status(status("b", Profile::Home));
        assert_eq!(
            get_inventory_impl(&state).await.unwrap_err(),
            INVENTORY_NOT_HOME
        );
        for p in [Profile::Unknown, Profile::NotMine] {
            state.set_network_status(status("a", p));
            assert_eq!(
                get_inventory_impl(&state).await.unwrap_err(),
                INVENTORY_NOT_HOME
            );
        }
        assert_eq!(
            INVENTORY_NOT_HOME,
            "Inventory is available on networks you've marked as home."
        );
        state.set_network_status(status("a", Profile::Home));
        assert!(get_inventory_impl(&state).await.unwrap().devices.is_empty());
    }
}
