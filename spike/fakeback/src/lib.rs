//! A fake backend for the spike: replays recorded Claude CLI output
//! through h7-claude's real parser and appends what it means to a thread
//! log.

use std::path::Path;
use std::time::Duration;

use spike_core::{Address, LogStore};

/// The nominal time between two fixture lines at speed 1.
pub const LINE_GAP: Duration = Duration::from_millis(20);

/// What one replay wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayStats {
    /// Log entries appended.
    pub events: usize,
    /// `subagent_start` entries among them.
    pub subagents: usize,
}

/// Replays `fixture` into `thread`'s log in `store`, pacing lines at
/// `LINE_GAP / speed` (`f64::INFINITY`: no pacing).
pub async fn replay(
    _fixture: &Path,
    _thread: &Address,
    _store: &dyn LogStore,
    _speed: f64,
) -> anyhow::Result<ReplayStats> {
    anyhow::bail!("not yet")
}
