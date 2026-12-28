//! A test clock for one node's plugins (`h7-server plugin test`).
//!
//! The plugin test harness runs a real plugin host on tokio's paused clock
//! and moves time itself. Two things it cannot see from outside the host:
//! what `Tasks:Now()` reads (the system time, by default), and when a
//! plugin's `Tasks` timers come due. A clock installed for a node answers
//! both for every plugin of that node. A server never installs one.
//!
//! Clocks are kept by node address, not in [`crate::host::PluginHostConfig`],
//! so the host's configuration and every caller of it stay as they are.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use std::time::Duration;

use h7_kernel::Address;

/// What a node's plugins read the time from, and tell about their timers.
pub trait PluginClock: Send + Sync {
    /// Unix time in milliseconds, for `Tasks:Now()` and `Timer:Next()`.
    fn now_ms(&self) -> f64;
    /// A plugin armed a `Tasks` timer that comes due `after` from now.
    fn armed(&self, after: Duration);
}

static CLOCKS: LazyLock<RwLock<HashMap<String, Arc<dyn PluginClock>>>> =
    LazyLock::new(RwLock::default);

/// Keeps `clock` for every plugin of `node` until the guard drops.
/// Plugins read it when they start: install it before the host starts.
#[must_use = "the clock is removed when the guard drops"]
pub fn install(node: &Address, clock: Arc<dyn PluginClock>) -> ClockGuard {
    let key = node.node_address().to_string();
    CLOCKS
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.clone(), clock);
    ClockGuard(key)
}

/// The clock of the node `addr` is on, if one is installed.
pub fn of(addr: &Address) -> Option<Arc<dyn PluginClock>> {
    let clocks = CLOCKS.read().unwrap_or_else(PoisonError::into_inner);
    if clocks.is_empty() {
        return None;
    }
    clocks.get(&addr.node_address().to_string()).cloned()
}

/// Removes its node's clock when dropped.
pub struct ClockGuard(String);

impl Drop for ClockGuard {
    fn drop(&mut self) {
        CLOCKS
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}
