include!("src/app_commands.rs");

fn main() {
    // Declaring the app's commands turns on Tauri's ACL for them: a window can
    // call a command only when its capability file grants `allow-<command>`.
    let attributes = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(APP_COMMANDS));
    if let Err(error) = tauri_build::try_build(attributes) {
        // Same report as `tauri_build::build()`: the whole error chain, then fail.
        println!("{error:#}");
        std::process::exit(1);
    }
}
