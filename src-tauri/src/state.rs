//! Shared application state, managed by Tauri.

use std::sync::{Arc, Mutex};

use netscope_core::monitor::SupervisorHandle;
use netscope_core::store::{ReadPool, StoreWriter};

pub struct AppState {
    pub reads: ReadPool,
    pub writer: Arc<StoreWriter>,
    /// The network the monitor last reported; `get_overview` reads this.
    pub current_network: Mutex<Option<String>>,
    /// Taken on quit so the monitor can shut down cleanly.
    pub supervisor: tokio::sync::Mutex<Option<SupervisorHandle>>,
    /// Debug builds only: the next probe call panics.
    #[cfg(debug_assertions)]
    pub panic_flag: Arc<std::sync::atomic::AtomicBool>,
}

impl AppState {
    pub fn new(reads: ReadPool, writer: Arc<StoreWriter>) -> Self {
        Self {
            reads,
            writer,
            current_network: Mutex::new(None),
            supervisor: tokio::sync::Mutex::new(None),
            #[cfg(debug_assertions)]
            panic_flag: Arc::default(),
        }
    }

    pub fn current_network(&self) -> Option<String> {
        self.current_network
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_current_network(&self, id: Option<String>) {
        *self
            .current_network
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = id;
    }
}
