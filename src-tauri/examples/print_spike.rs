//! M5 spike: can a hidden window be saved as an A4 PDF?
//!
//! Opens the UI's `index.html?print=1` in a hidden window, waits for it to
//! render, prints it to `%TEMP%\netscope-print-spike.pdf` and exits. No
//! plugins, no store, no state: it never touches `%APPDATA%\NetScope`.
//!
//! The UI must be embedded, which debug builds don't do on their own:
//!
//! ```text
//! pnpm -C ui build
//! cargo run -p netscope-app --example print_spike --features tauri/custom-protocol
//! ```
//!
//! The page's console logs errors for the app commands this example doesn't
//! register; that's expected.

use std::time::{Duration, Instant};

use netscope_app::pdf::{print_to_pdf, A4};
use tauri::{WebviewUrl, WebviewWindowBuilder};

/// Long enough for the app shell to load and render.
const RENDER_WAIT: Duration = Duration::from_secs(3);

fn main() {
    let launched = Instant::now();
    let mut context = tauri::generate_context!();
    // The config's main window would open visibly; only the print window is wanted.
    context.config_mut().app.windows.clear();

    tauri::Builder::default()
        .setup(move |app| {
            let window = WebviewWindowBuilder::new(
                app,
                "print",
                WebviewUrl::App("index.html?print=1".into()),
            )
            .visible(false)
            .focused(false)
            .skip_taskbar(true)
            .inner_size(794.0, 1123.0)
            .build()?;

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(RENDER_WAIT).await;
                let path = std::env::temp_dir().join("netscope-print-spike.pdf");
                // A file left by an earlier run must not pass for this one.
                let _ = std::fs::remove_file(&path);

                let started = Instant::now();
                let result = print_to_pdf(&window, &path, A4).await;
                let printing = started.elapsed();

                let code = match result.map(|()| std::fs::metadata(&path)) {
                    Ok(Ok(meta)) => {
                        println!("wrote {}", path.display());
                        println!("bytes: {}", meta.len());
                        println!("PrintToPdf took {} ms", printing.as_millis());
                        println!("total since launch {} ms", launched.elapsed().as_millis());
                        0
                    }
                    Ok(Err(e)) => {
                        eprintln!("PrintToPdf reported success but the file can't be read: {e}");
                        1
                    }
                    Err(e) => {
                        eprintln!("{e} (after {} ms)", printing.as_millis());
                        1
                    }
                };
                handle.exit(code);
            });
            Ok(())
        })
        .run(context)
        .expect("print spike failed to start");
}
