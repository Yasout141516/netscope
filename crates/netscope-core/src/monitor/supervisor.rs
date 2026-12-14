//! Restarts the runner after crashes and watches its heartbeat.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use super::runner::{self, wait_shutdown, RunCtl};
use super::{Clock, MonitorConfig, MonitorDeps, MonitorEvent};
use crate::model::MonitorHealth;

const BACKOFF_INITIAL: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// A run that completes this many ticks counts as healthy: backoff resets.
const GOOD_TICKS_TO_RESET: u32 = 12;
const STORM_WINDOW_MS: i64 = 600_000;
const STORM_COUNT: usize = 3;
const WATCHDOG_EVERY: Duration = Duration::from_secs(5);
const STALL_AFTER_MS: i64 = 15_000;
/// A gap between watchdog checks above this means a sleep or a clock change.
const CLOCK_JUMP_MS: i64 = 2 * WATCHDOG_EVERY.as_millis() as i64;

pub struct SupervisorHandle {
    health: watch::Receiver<MonitorHealth>,
    heartbeat: Arc<AtomicI64>,
    shutdown_tx: watch::Sender<bool>,
    join: JoinHandle<()>,
}

impl SupervisorHandle {
    pub fn health(&self) -> watch::Receiver<MonitorHealth> {
        self.health.clone()
    }

    /// Clock reading (ms) at the end of the latest tick.
    pub fn last_heartbeat_ms(&self) -> i64 {
        self.heartbeat.load(Ordering::SeqCst)
    }

    /// Closes any open incident, flushes the store and joins every task.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        if let Err(e) = self.join.await {
            tracing::warn!(error = %e, "monitor supervisor ended abnormally");
        }
    }
}

/// Must be called inside a tokio runtime. `deps_factory` runs once per run,
/// including every restart.
pub fn spawn_supervised(
    cfg: MonitorConfig,
    deps_factory: impl Fn() -> MonitorDeps + Send + 'static,
    events: mpsc::Sender<MonitorEvent>,
) -> SupervisorHandle {
    let (health_tx, health_rx) = watch::channel(MonitorHealth::Running);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let heartbeat = Arc::new(AtomicI64::new(0));
    let join = tokio::spawn(supervise(
        cfg,
        deps_factory,
        events,
        Arc::new(health_tx),
        Arc::clone(&heartbeat),
        shutdown_rx,
    ));
    SupervisorHandle {
        health: health_rx,
        heartbeat,
        shutdown_tx,
        join,
    }
}

fn shutdown_requested(rx: &watch::Receiver<bool>) -> bool {
    *rx.borrow() || rx.has_changed().is_err()
}

async fn supervise<F>(
    cfg: MonitorConfig,
    factory: F,
    events: mpsc::Sender<MonitorEvent>,
    health: Arc<watch::Sender<MonitorHealth>>,
    heartbeat: Arc<AtomicI64>,
    mut shutdown: watch::Receiver<bool>,
) where
    F: Fn() -> MonitorDeps + Send + 'static,
{
    let mut deps = factory();
    let mut store = Arc::clone(&deps.store);
    let clock = Arc::clone(&deps.clock);
    heartbeat.store(clock(), Ordering::SeqCst);
    let watchdog = tokio::spawn(watchdog(
        Arc::clone(&clock),
        Arc::clone(&heartbeat),
        Arc::clone(&health),
        shutdown.clone(),
    ));

    let mut backoff = BACKOFF_INITIAL;
    let mut restarts: VecDeque<i64> = VecDeque::new();
    let mut storm_armed = true;
    loop {
        let good_ticks = Arc::new(AtomicU32::new(0));
        heartbeat.store(clock(), Ordering::SeqCst);
        let ctl = RunCtl {
            heartbeat: Arc::clone(&heartbeat),
            good_ticks: Arc::clone(&good_ticks),
            health: Arc::clone(&health),
            shutdown: shutdown.clone(),
        };
        let outcome = tokio::spawn(runner::run(cfg.clone(), deps, events.clone(), ctl)).await;
        if shutdown_requested(&shutdown) {
            break;
        }
        match outcome {
            Ok(()) => tracing::error!("monitor run ended unexpectedly; restarting"),
            Err(e) if e.is_panic() => tracing::error!("monitor run panicked; restarting"),
            Err(e) => tracing::error!(error = %e, "monitor run was cancelled; restarting"),
        }
        health.send_replace(MonitorHealth::Paused {
            reason: "restarting".into(),
        });
        if good_ticks.load(Ordering::SeqCst) >= GOOD_TICKS_TO_RESET {
            backoff = BACKOFF_INITIAL;
        }

        let now = clock();
        restarts.push_back(now);
        while restarts
            .front()
            .is_some_and(|t| now.saturating_sub(*t) > STORM_WINDOW_MS)
        {
            restarts.pop_front();
        }
        if restarts.len() >= STORM_COUNT {
            if storm_armed {
                storm_armed = false;
                let count = u32::try_from(restarts.len()).unwrap_or(u32::MAX);
                tracing::error!(count, "monitor restart storm");
                if events
                    .try_send(MonitorEvent::RestartStorm { count })
                    .is_err()
                {
                    tracing::debug!("monitor event channel full; dropping restart storm event");
                }
            }
        } else {
            storm_armed = true;
        }

        let wait = backoff;
        backoff = (backoff * 2).min(BACKOFF_MAX);
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = wait_shutdown(&mut shutdown) => {
                // The crashed run's Drop queued its Close; make it durable.
                let s = Arc::clone(&store);
                let _ = cfg.probe_exec.run(move || s.flush()).await;
                break;
            }
        }
        deps = factory();
        store = Arc::clone(&deps.store);
    }
    if let Err(e) = watchdog.await {
        tracing::warn!(error = %e, "monitor watchdog ended abnormally");
    }
}

/// Flags `Stalled` when the heartbeat is stale and clears it when fresh.
/// It never touches `Paused`: the heartbeat is stale during a backoff.
async fn watchdog(
    clock: Clock,
    heartbeat: Arc<AtomicI64>,
    health: Arc<watch::Sender<MonitorHealth>>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut every = tokio::time::interval(WATCHDOG_EVERY);
    every.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last_check: Option<i64> = None;
    loop {
        tokio::select! {
            biased;
            _ = wait_shutdown(&mut shutdown) => return,
            _ = every.tick() => {}
        }
        let now = clock();
        // Checks are WATCHDOG_EVERY apart. A bigger gap (or the clock going
        // back) means the machine slept or the wall clock moved: the
        // heartbeat is old only because no tick has run since. Skip this one
        // check; a real stall is still caught by the next.
        let jumped = last_check.is_some_and(|prev| now < prev || now - prev > CLOCK_JUMP_MS);
        last_check = Some(now);
        if jumped {
            tracing::info!("wall clock jumped; skipping one heartbeat check");
            continue;
        }
        let age = now.saturating_sub(heartbeat.load(Ordering::SeqCst));
        health.send_if_modified(|h| match h {
            MonitorHealth::Running if age > STALL_AFTER_MS => {
                tracing::warn!(age_ms = age, "monitor heartbeat is stale");
                *h = MonitorHealth::Stalled;
                true
            }
            MonitorHealth::Stalled if age <= STALL_AFTER_MS => {
                *h = MonitorHealth::Running;
                true
            }
            _ => false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use crate::probe::fake::FakeProber;
    use std::sync::atomic::AtomicI64;
    use std::sync::Mutex;
    use tokio::time::{sleep, Instant};

    #[tokio::test(start_paused = true)]
    async fn panics_restart_with_backoff_and_storm_toast() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let starts: Arc<Mutex<Vec<Instant>>> = Arc::default();
        let (ev_tx, mut ev_rx) = mpsc::channel(256);
        let (starts2, fx2) = (Arc::clone(&starts), fx.clone());
        let handle = spawn_supervised(
            test_cfg(),
            move || {
                let mut s = starts2.lock().unwrap();
                s.push(Instant::now());
                let prober = if s.len() <= 3 {
                    FakeProber::new().panic_on_call(1)
                } else {
                    healthy_prober()
                };
                fx2.deps(prober, iface.clone())
            },
            ev_tx,
        );
        let health = handle.health();
        sleep(Duration::from_millis(500)).await;
        assert_eq!(
            *health.borrow(),
            MonitorHealth::Paused {
                reason: "restarting".into()
            }
        );
        sleep(Duration::from_secs(8)).await;
        assert_eq!(*health.borrow(), MonitorHealth::Running);
        {
            let s = starts.lock().unwrap();
            assert_eq!(s.len(), 4);
            let gaps: Vec<u64> = s.windows(2).map(|w| (w[1] - w[0]).as_secs()).collect();
            assert_eq!(gaps, vec![1, 2, 4]);
        }
        handle.shutdown().await;
        let mut storms = Vec::new();
        while let Ok(e) = ev_rx.try_recv() {
            if let MonitorEvent::RestartStorm { count } = e {
                storms.push(count);
            }
        }
        assert_eq!(storms, vec![3]);
    }

    #[tokio::test(start_paused = true)]
    async fn wall_clock_jump_after_sleep_is_not_a_stall() {
        // Waking from sleep moves the wall clock hours ahead before the
        // first post-wake tick has refreshed the heartbeat. That one check
        // must not report "stalled".
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let offset = Arc::new(AtomicI64::new(0));
        let base = Instant::now();
        let off2 = Arc::clone(&offset);
        let clock: Clock = Arc::new(move || {
            BASE_MS + base.elapsed().as_millis() as i64 + off2.load(Ordering::SeqCst)
        });
        // Ticks at 0, 7, 14 s; watchdog checks at 0, 5, 10, 15 s. The jump at
        // 8 s is first seen by the check at 10 s, before the tick at 14 s.
        let cfg = MonitorConfig {
            tick: Duration::from_secs(7),
            ..test_cfg()
        };
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            cfg,
            move || {
                let mut d = fx2.deps(healthy_prober(), iface.clone());
                d.clock = Arc::clone(&clock);
                d
            },
            ev_tx,
        );
        let seen: Arc<Mutex<Vec<MonitorHealth>>> = Arc::default();
        let (mut rx, seen2) = (handle.health(), Arc::clone(&seen));
        tokio::spawn(async move {
            while rx.changed().await.is_ok() {
                let h = rx.borrow_and_update().clone();
                seen2.lock().unwrap().push(h);
            }
        });
        sleep(Duration::from_secs(8)).await;
        offset.store(9 * 3_600_000, Ordering::SeqCst);
        sleep(Duration::from_secs(20)).await;
        assert!(
            !seen.lock().unwrap().contains(&MonitorHealth::Stalled),
            "{:?}",
            seen.lock().unwrap()
        );
        assert_eq!(*handle.health().borrow(), MonitorHealth::Running);
        handle.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn stale_heartbeat_reports_stalled() {
        let fx = Fixture::new();
        let iface = FakeIface::new(home_iface());
        let stall = Arc::new(tokio::sync::Notify::new());
        let mut cfg = test_cfg();
        cfg.stall = Some(Arc::clone(&stall));
        let (ev_tx, _ev_rx) = mpsc::channel(256);
        let fx2 = fx.clone();
        let handle = spawn_supervised(
            cfg,
            move || fx2.deps(healthy_prober(), iface.clone()),
            ev_tx,
        );
        let mut health = handle.health();
        let t0 = Instant::now();
        tokio::time::timeout(
            Duration::from_secs(60),
            health.wait_for(|h| *h == MonitorHealth::Stalled),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(t0.elapsed() > Duration::from_secs(15));
        stall.notify_one();
        tokio::time::timeout(
            Duration::from_secs(60),
            health.wait_for(|h| *h == MonitorHealth::Running),
        )
        .await
        .unwrap()
        .unwrap();
        handle.shutdown().await;
    }
}
