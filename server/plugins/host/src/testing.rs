//! Fakes for tests of code that uses the plugin host (`testing` feature).

use std::sync::{Arc, Mutex, PoisonError};

use h7_kernel::Address;
use h7_services_api::pb::intents as i;
use h7_services_api::rt::ServiceError;
use h7_statetree::Value;
use tokio::sync::Notify;

use crate::host::{PluginHost, lock};
use crate::ui::{IntentSink, UiSink};

/// One write a [`FakeUiSink`] got.
#[derive(Debug, Clone, PartialEq)]
pub enum UiWrite {
    Set(Address, Vec<(&'static str, Value)>),
    Remove(Address),
}

impl UiWrite {
    pub fn addr(&self) -> &Address {
        match self {
            UiWrite::Set(a, _) | UiWrite::Remove(a) => a,
        }
    }
}

/// A [`UiSink`] that records every write, in order.
#[derive(Default)]
pub struct FakeUiSink {
    writes: Mutex<Vec<UiWrite>>,
    changed: Notify,
}

impl FakeUiSink {
    /// Every write so far.
    pub fn writes(&self) -> Vec<UiWrite> {
        self.writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Waits for the writes until `f` finds what it looks for.
    pub async fn until<T>(&self, f: impl Fn(&[UiWrite]) -> Option<T>) -> T {
        loop {
            // Made before the check: a write after it still wakes it.
            let next = self.changed.notified();
            if let Some(t) = f(&self.writes()) {
                return t;
            }
            next.await;
        }
    }

    fn push(&self, w: UiWrite) {
        self.writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(w);
        self.changed.notify_waiters();
    }
}

impl UiSink for FakeUiSink {
    fn set(&self, addr: &Address, props: Vec<(&'static str, Value)>) {
        self.push(UiWrite::Set(addr.clone(), props));
    }

    fn remove(&self, addr: &Address) {
        self.push(UiWrite::Remove(addr.clone()));
    }
}

/// A recording [`UiSink`].
pub fn fake_ui_sink() -> Arc<FakeUiSink> {
    Arc::new(FakeUiSink::default())
}

/// An [`IntentSink`] with one window that takes every intent: it records
/// each, with its target, in order.
#[derive(Default)]
pub struct FakeIntentSink {
    sent: Mutex<Vec<(i::Intent, i::Target)>>,
    changed: Notify,
}

impl FakeIntentSink {
    /// Every intent so far.
    pub fn sent(&self) -> Vec<(i::Intent, i::Target)> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Waits for the intents until `f` finds what it looks for.
    pub async fn until<T>(&self, f: impl Fn(&[(i::Intent, i::Target)]) -> Option<T>) -> T {
        loop {
            // Made before the check: an intent after it still wakes it.
            let next = self.changed.notified();
            if let Some(t) = f(&self.sent()) {
                return t;
            }
            next.await;
        }
    }
}

impl IntentSink for FakeIntentSink {
    fn deliver(&self, intent: i::Intent, target: i::Target) -> Result<(), ServiceError> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((intent, target));
        self.changed.notify_waiters();
        Ok(())
    }
}

/// A recording [`IntentSink`].
pub fn fake_intent_sink() -> Arc<FakeIntentSink> {
    Arc::new(FakeIntentSink::default())
}

/// What a plugin host holds beyond the state tree and the logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holds {
    /// Plugin VMs on the pool. Each holds its plugin's commands, keys,
    /// signal connections, timers and exports.
    pub vms: usize,
    /// Prompts still waiting for an answer.
    pub prompts: usize,
}

/// What `host` holds now.
pub fn holds(host: &PluginHost) -> Holds {
    let s = &host.0;
    Holds {
        vms: s.shared.pool.live(),
        prompts: lock(&s.asks).len(),
    }
}
