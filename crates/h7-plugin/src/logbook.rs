//! The last lines each plugin logged, kept in the server for `h7 plugin logs`, and a broadcast of
//! new lines for followers. Fed by `InstanceConfig.log_sink`, so it sees exactly what `h7.log`
//! and `print` wrote.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use h7_protocol::devtools::PluginLogLine;
use tokio::sync::broadcast;

use crate::api::LogLevel;
use crate::instance::LogSink;

/// Lines kept per plugin.
pub const LOG_LINES_KEPT: usize = 1000;
/// Lines a slow follower may fall behind before it misses some.
const FOLLOW_BUFFER: usize = 1024;

pub struct LogBook {
    lines: Mutex<HashMap<String, VecDeque<PluginLogLine>>>,
    seq: AtomicU64,
    tx: broadcast::Sender<PluginLogLine>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) fn level_name(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Debug => "debug",
        LogLevel::Info => "info",
        LogLevel::Warn => "warn",
        LogLevel::Error => "error",
    }
}

impl LogBook {
    pub fn new() -> Arc<LogBook> {
        Arc::new(LogBook {
            lines: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(0),
            tx: broadcast::channel(FOLLOW_BUFFER).0,
        })
    }

    /// What `InstanceConfig.log_sink` gets for `plugin`.
    pub fn sink(self: &Arc<Self>, plugin: &str) -> LogSink {
        let (book, plugin) = (Arc::clone(self), plugin.to_owned());
        Arc::new(move |level, text| book.push(&plugin, level_name(level), text))
    }

    pub fn push(&self, plugin: &str, level: &str, text: &str) {
        let line = PluginLogLine {
            plugin: plugin.to_owned(),
            seq: self.seq.fetch_add(1, Ordering::Relaxed) + 1,
            at_ms: now_ms(),
            level: level.to_owned(),
            text: text.to_owned(),
        };
        {
            let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
            let list = lines.entry(plugin.to_owned()).or_default();
            if list.len() == LOG_LINES_KEPT {
                list.pop_front();
            }
            list.push_back(line.clone());
        }
        // An error only means nobody follows.
        let _ = self.tx.send(line);
    }

    /// The last `n` lines of `plugin` (all kept when `None`), oldest first.
    pub fn last(&self, plugin: &str, n: Option<usize>) -> Vec<PluginLogLine> {
        let lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(list) = lines.get(plugin) else {
            return Vec::new();
        };
        let skip = n.map_or(0, |n| list.len().saturating_sub(n));
        list.iter().skip(skip).cloned().collect()
    }

    /// Whether `plugin` ever logged a line.
    pub fn has(&self, plugin: &str) -> bool {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(plugin)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<PluginLogLine> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::api::LogLevel;

    #[test]
    fn lines_are_kept_per_plugin_numbered_and_capped() {
        let book = LogBook::new();
        let sink = book.sink("a");
        sink(LogLevel::Info, "one");
        sink(LogLevel::Warn, "two");
        book.push("b", "error", "other");
        let a = book.last("a", None);
        assert_eq!(
            a.iter()
                .map(|l| (l.level.as_str(), l.text.as_str()))
                .collect::<Vec<_>>(),
            [("info", "one"), ("warn", "two")]
        );
        assert!(a[0].seq < a[1].seq && a[0].plugin == "a");
        assert_eq!(book.last("a", Some(1))[0].text, "two");
        assert!(book.last("a", Some(0)).is_empty());
        assert!(book.has("b") && !book.has("c"));
        for i in 0..(LOG_LINES_KEPT + 5) {
            book.push("a", "debug", &format!("n{i}"));
        }
        let kept = book.last("a", None);
        assert_eq!(kept.len(), LOG_LINES_KEPT);
        assert_eq!(
            kept.last().unwrap().text,
            format!("n{}", LOG_LINES_KEPT + 4)
        );
    }

    #[test]
    fn followers_see_new_lines() {
        let book = LogBook::new();
        let mut rx = book.subscribe();
        book.push("a", "info", "live");
        let line = rx.try_recv().unwrap();
        assert_eq!((line.plugin.as_str(), line.text.as_str()), ("a", "live"));
    }
}
