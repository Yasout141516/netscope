//! File logging and the panic hook.

use std::path::{Path, PathBuf};

use log::{Log, Metadata, Record};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{Builder, Rotation};
use tracing_log::LogTracer;
#[cfg(debug_assertions)]
use tracing_subscriber::fmt::writer::MakeWriterExt;
use tracing_subscriber::EnvFilter;

/// Rotating log files kept on disk.
const MAX_LOG_FILES: usize = 7;
/// Per-file size cap.
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// `%LOCALAPPDATA%\NetScope\logs`.
pub fn log_dir() -> PathBuf {
    local_app_data().join("NetScope").join("logs")
}

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

/// Starts the rolling file log and installs the panic hook. Keep the returned
/// guard alive for the whole process; dropping it stops the log writer.
pub fn init() -> Option<WorkerGuard> {
    init_in(&log_dir())
}

fn init_in(dir: &Path) -> Option<WorkerGuard> {
    // The appender prunes old files before it creates the directory.
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("cannot create log directory {}: {e}", dir.display());
        return None;
    }
    let appender = Builder::new()
        .rotation(Rotation::DAILY)
        .filename_prefix("netscope")
        .filename_suffix("log")
        .max_log_files(MAX_LOG_FILES)
        .build(dir);
    let appender = match appender {
        Ok(a) => a,
        Err(e) => {
            eprintln!("cannot open log directory {}: {e}", dir.display());
            return None;
        }
    };
    let (writer, guard) = tracing_appender::non_blocking(SizeCapped::new(appender));
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false);
    // In debug builds also echo to the console.
    #[cfg(debug_assertions)]
    let subscriber = builder.with_writer(writer.and(std::io::stderr)).finish();
    #[cfg(not(debug_assertions))]
    let subscriber = builder.with_writer(writer).finish();
    // Not `try_init`: that would bridge `log` records at whatever level
    // `RUST_LOG` allows.
    if tracing::subscriber::set_global_default(subscriber).is_err() {
        return Some(guard);
    }
    if log::set_boxed_logger(Box::new(CappedLog(LogTracer::new()))).is_ok() {
        log::set_max_level(LOG_CRATE_MAX);
    }
    install_panic_hook();
    Some(guard)
}

/// The most verbose `log` record passed on to `tracing`, whatever `RUST_LOG`
/// says. Our own code logs through `tracing`; the `log` crate carries other
/// crates' lines, and their debug lines can hold what the log file never
/// does: ureq, for one, logs each request's URL, with the router's IP in it.
const LOG_CRATE_MAX: log::LevelFilter = log::LevelFilter::Warn;

/// The `log` to `tracing` bridge, capped at `LOG_CRATE_MAX` for every target.
/// The global `log` max level drops louder records in the macros already;
/// this also drops any that reach the logger another way.
struct CappedLog(LogTracer);

impl Log for CappedLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= LOG_CRATE_MAX && self.0.enabled(metadata)
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            self.0.log(record);
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!("panic: {info}\n{backtrace}");
    }));
}

/// `tracing-appender` rotates by day but has no size limit, so this drops
/// lines once the current day's file has had `MAX_LOG_BYTES` written to it by
/// this process. With 7 daily files kept, disk use stays near 7 x 5 MB.
struct SizeCapped<W> {
    inner: W,
    day: chrono::NaiveDate,
    written: u64,
}

impl<W> SizeCapped<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            day: chrono::Local::now().date_naive(),
            written: 0,
        }
    }
}

impl<W: std::io::Write> std::io::Write for SizeCapped<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let today = chrono::Local::now().date_naive();
        if today != self.day {
            self.day = today;
            self.written = 0;
        }
        if self.written >= MAX_LOG_BYTES {
            // Pretend success: dropping log lines beats failing the logger.
            return Ok(buf.len());
        }
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// What `spec` (as `RUST_LOG`) lets through: `log` records from other
    /// crates, sent through the bridge, and our own `tracing` lines.
    fn logged_with(spec: &str) -> String {
        let buf = Buf::default();
        let out = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::new(spec))
            .with_ansi(false)
            .with_writer(move || out.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let bridge = CappedLog(LogTracer::new());
            let send = |level, target, msg: &str| {
                bridge.log(
                    &Record::builder()
                        .level(level)
                        .target(target)
                        .args(format_args!("{msg}"))
                        .build(),
                );
            };
            send(
                log::Level::Debug,
                "ureq::run",
                "GET http://192.168.1.1:5000/desc.xml",
            );
            send(
                log::Level::Trace,
                "ureq_proto::client",
                "POST http://192.168.1.1:5000/ctl",
            );
            send(log::Level::Info, "some_crate", "info from 192.168.1.1");
            send(
                log::Level::Debug,
                "any_crate::module",
                "debug from 192.168.1.1",
            );
            send(log::Level::Warn, "ureq::run", "ureq warning");
            send(log::Level::Error, "any_crate", "a crate's error");
            tracing::debug!(target: "netscope_app::security", "our own debug line");
        });
        let bytes = buf.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn other_crates_log_records_stop_at_warn_whatever_rust_log_says() {
        for spec in ["debug", "trace", "debug,ureq=trace,any_crate=trace"] {
            let text = logged_with(spec);
            assert!(!text.contains("192.168.1.1"), "{spec}: {text}");
            assert!(text.contains("ureq warning"), "{spec}: {text}");
            assert!(text.contains("a crate's error"), "{spec}: {text}");
            assert!(text.contains("our own debug line"), "{spec}: {text}");
        }
    }
}
