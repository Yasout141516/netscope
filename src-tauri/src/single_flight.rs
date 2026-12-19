//! One job at a time: a caller that arrives while a job runs joins it, waits
//! it out, or is skipped, as its `admit` rule says.

use std::any::Any;
use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::sync::broadcast;

use crate::state::lock;

/// What a caller does about the job already running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    /// Takes the running job's result as its own.
    Join,
    /// Waits for it to end, then tries again.
    Wait,
    /// Gives up at once.
    Skip,
}

/// A finished job's result, shared with everyone who joined it. Jobs of
/// different result types can share one slot; only same-type jobs are joined.
type Shared = Result<Arc<dyn Any + Send + Sync>, String>;

struct Running<K> {
    key: K,
    tx: broadcast::Sender<Shared>,
}

pub struct SingleFlight<K> {
    slot: Arc<Mutex<Option<Running<K>>>>,
    /// The error every caller gets when the job panics.
    failed: &'static str,
    /// Logged when the job panics.
    what: &'static str,
}

impl<K: Send + 'static> SingleFlight<K> {
    pub fn new(failed: &'static str, what: &'static str) -> Self {
        Self {
            slot: Arc::default(),
            failed,
            what,
        }
    }

    /// True when no job is running.
    #[cfg(test)]
    pub fn is_idle(&self) -> bool {
        lock(&self.slot).is_none()
    }

    /// Runs `start()` as the one job in flight under `key`, or applies `admit`
    /// to the running job's key. `None` when skipped. The job runs on its own
    /// task, so it finishes (and clears the slot) even if the caller goes
    /// away, and a panic in it becomes the `failed` error for every caller
    /// instead of a hang.
    pub async fn run<T, F>(
        &self,
        key: K,
        admit: impl Fn(&K) -> Admit,
        start: impl FnOnce() -> F,
    ) -> Option<Result<T, String>>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        self.run_with(key, |running, _| admit(running), start).await
    }

    /// `run` where `admit` also sees this caller's own key.
    async fn run_with<T, F>(
        &self,
        key: K,
        admit: impl Fn(&K, &K) -> Admit,
        start: impl FnOnce() -> F,
    ) -> Option<Result<T, String>>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let mut first = Some((key, start));
        loop {
            let (mut rx, joined) = {
                let mut guard = lock(&self.slot);
                match guard.as_ref() {
                    Some(r) => match admit(&r.key, first.as_ref().map_or(&r.key, |f| &f.0)) {
                        Admit::Skip => return None,
                        a => (r.tx.subscribe(), a == Admit::Join),
                    },
                    None => {
                        let Some((key, start)) = first.take() else {
                            return Some(Err(self.failed.to_string()));
                        };
                        let (tx, rx) = broadcast::channel(1);
                        *guard = Some(Running {
                            key,
                            tx: tx.clone(),
                        });
                        let job = tokio::spawn(start());
                        let (slot, failed, what) = (Arc::clone(&self.slot), self.failed, self.what);
                        tokio::spawn(async move {
                            let outcome = match job.await {
                                Ok(r) => r.map(|v| Arc::new(v) as Arc<dyn Any + Send + Sync>),
                                Err(e) => {
                                    tracing::warn!(error = %e, "{what}");
                                    Err(failed.to_string())
                                }
                            };
                            // Clear before sending: a caller arriving after
                            // this starts afresh.
                            lock(&slot).take();
                            let _ = tx.send(outcome);
                        });
                        (rx, true)
                    }
                }
            };
            let result = rx.recv().await;
            if joined {
                return Some(match result {
                    Ok(Ok(v)) => v
                        .downcast_ref::<T>()
                        .cloned()
                        .ok_or_else(|| self.failed.to_string()),
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(self.failed.to_string()),
                });
            }
            // Something else was running; it is over, so try again.
        }
    }
}

impl<K: Send + PartialEq + 'static> SingleFlight<K> {
    /// A caller with the running job's key joins it; one with another key
    /// waits it out and then starts afresh. Never skipped.
    pub async fn run_keyed<T, F>(&self, key: K, start: impl FnOnce() -> F) -> Result<T, String>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let admit = |running: &K, mine: &K| {
            if running == mine {
                Admit::Join
            } else {
                Admit::Wait
            }
        };
        self.run_with(key, admit, start)
            .await
            .unwrap_or_else(|| Err(self.failed.to_string()))
    }
}
