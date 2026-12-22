include!("src/app_commands.rs");

fn main() {
    // Declaring the app's commands turns on Tauri's ACL for them: a window can
    // call a command only when its capability file grants `allow-<command>`.
    let all: Vec<&'static str> = APP_COMMANDS
        .iter()
        .chain(DEBUG_ONLY_COMMANDS)
        .copied()
        .collect();
    let attributes = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(all.leak()));
    if let Err(error) = tauri_build::try_build(attributes) {
        // Same report as `tauri_build::build()`: the whole error chain, then fail.
        println!("{error:#}");
        std::process::exit(1);
    }
}
