#[cfg(test)]
mod app_commands;
#[cfg(test)]
mod capabilities;
pub mod commands;
pub mod devices;
pub mod events;
pub mod export;
pub mod logging;
pub mod main_window;
pub mod monitor;
pub mod pdf;
pub mod print_window;
pub mod reports;
pub mod security;
pub mod single_flight;
pub mod state;
#[cfg(test)]
mod test_support;
pub mod tray;
pub mod wifi;

use std::sync::{Arc, OnceLock};

use netscope_core::monitor::system_clock;
use netscope_core::store::{open_store, ReadPool};
use tauri::{Manager, RunEvent, WindowEvent};
use tauri_specta::{collect_commands, collect_events, Builder};
use tokio::sync::mpsc;

use crate::state::AppState;

/// Monitor events are small and bursts are short; this only needs to absorb
/// UI hiccups.
const EVENT_QUEUE: usize = 256;

fn specta_builder() -> Builder<tauri::Wry> {
    // Timestamps are epoch milliseconds (about 2^41) and ids are small, so
    // every i64 on the wire is exactly representable as a JS number.
    let builder = Builder::<tauri::Wry>::new()
        .dangerously_cast_bigints_to_number()
        .events(collect_events![
            events::MonitorTick,
            events::MonitorHealthChanged,
            events::StoreHealthChanged,
            events::NetworkChanged,
            events::Incident,
            events::DiagnoseProgress,
            devices::DevicesChanged,
            devices::DeviceScan,
        ]);
    #[cfg(debug_assertions)]
    let builder = builder.commands(collect_commands![
        commands::get_overview,
        commands::get_monitor_week,
        commands::get_settings,
        commands::get_status,
        commands::set_theme,
        commands::set_density,
        commands::set_isp_name,
        reports::get_isp_report,
        reports::get_inventory,
        export::export_isp_pdf,
        export::export_inventory_pdf,
        export::export_inventory_csv,
        export::get_print_job,
        export::print_ready,
        commands::set_network_profile,
        commands::run_diagnosis,
        commands::get_incident_diagnosis,
        commands::list_incidents,
        devices::list_devices,
        devices::scan_devices,
        devices::identify_device,
        devices::rename_device,
        devices::set_device_known,
        devices::merge_devices,
        wifi::get_wifi,
        wifi::scan_wifi,
        wifi::open_location_settings,
        security::get_security,
        security::get_security_badge,
        security::run_security_check,
        security::set_finding_status,
        security::open_router_page,
        commands::debug_panic_monitor,
    ]);
    #[cfg(not(debug_assertions))]
    let builder = builder.commands(collect_commands![
        commands::get_overview,
        commands::get_monitor_week,
        commands::get_settings,
        commands::get_status,
        commands::set_theme,
        commands::set_density,
        commands::set_isp_name,
        reports::get_isp_report,
        reports::get_inventory,
        export::export_isp_pdf,
        export::export_inventory_pdf,
        export::export_inventory_csv,
        export::get_print_job,
        export::print_ready,
        commands::set_network_profile,
        commands::run_diagnosis,
        commands::get_incident_diagnosis,
        commands::list_incidents,
        devices::list_devices,
        devices::scan_devices,
        devices::identify_device,
        devices::rename_device,
        devices::set_device_known,
        devices::merge_devices,
        wifi::get_wifi,
        wifi::scan_wifi,
        wifi::open_location_settings,
        security::get_security,
        security::get_security_badge,
        security::run_security_check,
        security::set_finding_status,
        security::open_router_page,
    ]);
    builder
}

const BINDINGS_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/src/ipc/bindings.ts");

/// Writes `ui/src/ipc/bindings.ts`. Debug builds only; release builds ship
/// with the checked-in file.
#[cfg(debug_assertions)]
fn export_bindings(builder: &Builder<tauri::Wry>) {
    if let Err(e) = builder.export(specta_typescript::Typescript::default(), BINDINGS_PATH) {
        eprintln!("could not export TypeScript bindings: {e}");
    }
}

/// Regenerates the bindings without starting the app (a debug run would open
/// the real database): `cargo test -p netscope-app export_bindings_file -- --ignored`.
#[cfg(all(test, debug_assertions))]
mod bindings {
    #[test]
    #[ignore = "writes ui/src/ipc/bindings.ts"]
    fn export_bindings_file() {
        super::specta_builder()
            .export(
                specta_typescript::Typescript::default(),
                super::BINDINGS_PATH,
            )
            .expect("export bindings");
    }
}

/// Tokio workers for the app's async work. It is a 5 s tick and the odd
/// command; blocking work (probes, scans, SQLite reads) goes to
/// `spawn_blocking`, which keeps its own pool. Tauri's default is one worker
/// per logical core.
const RUNTIME_WORKERS: usize = 2;

/// Lives as long as the process: Tauri only holds a handle to it.
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn build_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(RUNTIME_WORKERS)
        .enable_all()
        .build()
}

/// Gives Tauri the small runtime. Must run before anything touches
/// `tauri::async_runtime`; if the runtime can't be built, Tauri's default
/// is used.
fn use_small_runtime() {
    match build_runtime() {
        Ok(rt) => tauri::async_runtime::set(RUNTIME.get_or_init(|| rt).handle().clone()),
        Err(e) => tracing::warn!(error = %e, "could not build the app runtime; using the default"),
    }
}

#[cfg(test)]
mod runtime_tests {
    #[test]
    fn the_app_runtime_has_two_workers_and_a_blocking_pool() {
        let rt = super::build_runtime().expect("runtime");
        assert_eq!(rt.metrics().num_workers(), 2);
        let answer = rt.block_on(async { tokio::task::spawn_blocking(|| 42).await });
        assert_eq!(answer.unwrap(), 42);
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    main_window::manage(app.handle());
    let data_dir = monitor::app_data_dir();
    let db_path = data_dir.join("netscope.db");
    let (writer, report) = open_store(&db_path, system_clock()())?;
    tracing::info!(?report, db = %db_path.display(), "store opened");
    let writer = Arc::new(writer);
    let reads = ReadPool::open(&db_path)?;
    let handle = app.handle().clone();

    let state = AppState::new(reads, Arc::clone(&writer));
    // The UI reads this from get_status and shows a one-time notice.
    state.set_recovered_from(
        report
            .recovered_from
            .as_ref()
            .map(|p| p.display().to_string()),
    );
    #[cfg(debug_assertions)]
    let panic_flag = Arc::clone(&state.panic_flag);
    app.manage(state);

    let (tx, rx) = mpsc::channel(EVENT_QUEUE);
    // `spawn_supervised` needs a tokio runtime context.
    let supervisor = tauri::async_runtime::block_on(async {
        monitor::start(
            writer,
            tx,
            #[cfg(debug_assertions)]
            panic_flag,
        )
    })?;
    app.state::<AppState>()
        .set_monitor_health(supervisor.health());
    tauri::async_runtime::spawn(events::forward_watch(
        handle.clone(),
        supervisor.health(),
        events::MonitorHealthChanged,
    ));
    let store_health = app.state::<AppState>().writer.health();
    tauri::async_runtime::spawn(events::forward_watch(
        handle.clone(),
        store_health,
        events::StoreHealthChanged,
    ));
    tauri::async_runtime::spawn(events::forward_events(handle.clone(), rx));
    tauri::async_runtime::block_on(async {
        *app.state::<AppState>().supervisor.lock().await = Some(supervisor);
    });

    devices::use_tauri_events(&app.state::<AppState>(), &handle);
    tauri::async_runtime::spawn(devices::run_background(handle.clone()));

    tray::build(&handle)?;
    Ok(())
}

pub fn run() {
    let _log_guard = logging::init();
    use_small_runtime();
    let builder = specta_builder();
    #[cfg(debug_assertions)]
    export_bindings(&builder);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            main_window::show(app);
        }))
        .plugin(tauri_plugin_notification::init())
        // The Save dialog is opened from Rust only; no window may open it.
        .plugin(tauri_plugin_dialog::init())
        // Opens the router page from Rust only; no capability grants it to a window.
        .plugin(tauri_plugin_opener::init())
        // Registered but never enabled here: autostart stays off until the user opts in.
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            builder.mount_events(app)?;
            setup(app).inspect_err(|e| tracing::error!(error = %e, "startup failed"))
        })
        .on_window_event(|window, event| {
            // Closing the main window hides it (and frees it later); Tray >
            // Quit is the way out.
            // Other windows (the print window) close as usual.
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() != main_window::MAIN_WINDOW {
                    return;
                }
                api.prevent_close();
                main_window::hide(window.app_handle());
            }
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run(|_, event| {
            if let RunEvent::ExitRequested { code, api, .. } = event {
                if main_window::stays_in_tray(code) {
                    api.prevent_exit();
                }
            }
        }),
        Err(e) => {
            tracing::error!(error = %e, "tauri failed to build");
            std::process::exit(1);
        }
    }
}
