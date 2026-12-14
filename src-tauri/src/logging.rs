//! File logging and the panic hook.

use std::path::{Path, PathBuf};

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{Builder, Rotation};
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
    let init = builder.with_writer(writer.and(std::io::stderr)).try_init();
    #[cfg(not(debug_assertions))]
    let init = builder.with_writer(writer).try_init();
    if init.is_err() {
        return Some(guard);
    }
    install_panic_hook();
    Some(guard)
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
