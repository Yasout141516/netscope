pub mod commands;
pub mod events;
pub mod logging;
pub mod monitor;
pub mod state;
pub mod tray;

use std::sync::Arc;

use netscope_core::monitor::system_clock;
use netscope_core::store::{open_store, ReadPool};
use tauri::{AppHandle, Manager, WindowEvent};
use tauri_specta::{collect_commands, collect_events, Builder, Event};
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
            events::StoreRecovered,
        ]);
    #[cfg(debug_assertions)]
    let builder = builder.commands(collect_commands![
        commands::get_overview,
        commands::get_settings,
        commands::get_status,
        commands::set_theme,
        commands::set_density,
        commands::set_network_profile,
        commands::debug_panic_monitor,
    ]);
    #[cfg(not(debug_assertions))]
    let builder = builder.commands(collect_commands![
        commands::get_overview,
        commands::get_settings,
        commands::get_status,
        commands::set_theme,
        commands::set_density,
        commands::set_network_profile,
    ]);
    builder
}

/// Writes `ui/src/ipc/bindings.ts`. Debug builds only; release builds ship
/// with the checked-in file.
#[cfg(debug_assertions)]
fn export_bindings(builder: &Builder<tauri::Wry>) {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/src/ipc/bindings.ts");
    if let Err(e) = builder.export(specta_typescript::Typescript::default(), path) {
        eprintln!("could not export TypeScript bindings: {e}");
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = monitor::app_data_dir();
    let db_path = data_dir.join("netscope.db");
    let (writer, report) = open_store(&db_path, system_clock()())?;
    tracing::info!(?report, db = %db_path.display(), "store opened");
    let writer = Arc::new(writer);
    let reads = ReadPool::open(&db_path)?;
    let handle = app.handle().clone();
    if let Some(moved) = &report.recovered_from {
        let notice = events::StoreRecovered {
            moved_to: moved.display().to_string(),
        };
        // The window may not be listening yet, so retry once it has loaded.
        tauri::async_runtime::spawn(emit_recovered_later(handle.clone(), notice));
    }

    let state = AppState::new(reads, Arc::clone(&writer));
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

    tray::build(&handle)?;
    Ok(())
}

async fn emit_recovered_later(app: AppHandle, notice: events::StoreRecovered) {
    // Emit a few times over the first seconds; the UI treats it as idempotent.
    for _ in 0..3 {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if let Err(e) = notice.emit(&app) {
            tracing::warn!(error = %e, "store-recovered emit failed");
        }
    }
}

pub fn run() {
    let _log_guard = logging::init();
    let builder = specta_builder();
    #[cfg(debug_assertions)]
    export_bindings(&builder);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main(app);
        }))
        .plugin(tauri_plugin_notification::init())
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
            // Closing the window hides it; Tray > Quit is the way out.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if let Err(e) = window.hide() {
                    tracing::warn!(error = %e, "cannot hide window");
                }
            }
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run(|_, _| {}),
        Err(e) => {
            tracing::error!(error = %e, "tauri failed to build");
            std::process::exit(1);
        }
    }
}
