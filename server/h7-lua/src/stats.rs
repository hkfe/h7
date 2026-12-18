//! What each plugin costs: how long it took to load, how long its entries
//! (events, keys, calls, timers, approvals) take, its overruns and errors,
//! and its last log lines. Kept across reloads, and shared by every
//! runtime H7 has, like the [`crate::FaultBook`]; the health page reads it.
//!
//! Times are taken for the outer entries only: one H7 called, not the
//! plugin calls it made inside. A log line goes through the secret
//! scrubber before it is kept.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::PluginId;

/// The upper bounds of the time buckets, in ms; the last is everything
/// slower.
pub const BUCKETS_MS: [u64; 7] = [1, 2, 5, 10, 20, 50, 100];
/// Log lines kept per plugin.
pub const LOG_LINES: usize = 200;

/// One kind of entry's times.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Times {
    pub count: u64,
    pub total: Duration,
    pub max: Duration,
    /// How many took up to each of [`BUCKETS_MS`], then the rest.
    pub buckets: [u64; 8],
}

impl Times {
    fn add(&mut self, took: Duration) {
        self.count += 1;
        self.total += took;
        self.max = self.max.max(took);
        let ms = took.as_secs_f64() * 1000.0;
        let at = (BUCKETS_MS.iter())
            .position(|b| ms <= *b as f64)
            .unwrap_or(BUCKETS_MS.len());
        self.buckets[at] += 1;
    }

    /// The bucket bound at or under which 95% of them took (`None` for
    /// one slower than the last bound, or none at all).
    pub fn p95_ms(&self) -> Option<u64> {
        let want = (self.count * 95).div_ceil(100);
        let mut seen = 0;
        for (at, n) in self.buckets.iter().enumerate() {
            seen += n;
            if seen >= want && want > 0 {
                return BUCKETS_MS.get(at).copied();
            }
        }
        None
    }
}

/// One plugin's numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginStats {
    /// How long its last load took.
    pub load: Option<Duration>,
    /// By kind: `event`, `key`, `call`, `timer`, `approval`.
    pub entries: BTreeMap<String, Times>,
    pub overruns: u64,
    pub errors: u64,
    /// Its last [`LOG_LINES`] lines, oldest first.
    pub log: VecDeque<String>,
}

#[derive(Clone, Default)]
pub struct StatsBook(Arc<Mutex<BTreeMap<PluginId, PluginStats>>>);

impl StatsBook {
    pub fn new() -> Self {
        Self::default()
    }

    /// Plugin `id`'s numbers.
    pub fn get(&self, id: &PluginId) -> Option<PluginStats> {
        self.with(|book| book.get(id).cloned())
    }

    fn with<T>(&self, f: impl FnOnce(&mut BTreeMap<PluginId, PluginStats>) -> T) -> T {
        let mut book = match self.0.lock() {
            Ok(book) => book,
            Err(poisoned) => poisoned.into_inner(),
        };
        f(&mut book)
    }

    pub(crate) fn loaded(&self, id: &PluginId, took: Duration) {
        self.with(|book| book.entry(id.clone()).or_default().load = Some(took));
    }

    pub(crate) fn entered(&self, id: &PluginId, kind: &str, took: Duration) {
        self.with(|book| {
            let stats = book.entry(id.clone()).or_default();
            stats.entries.entry(kind.to_string()).or_default().add(took);
        });
    }

    pub(crate) fn overran(&self, id: &PluginId) {
        self.with(|book| book.entry(id.clone()).or_default().overruns += 1);
    }

    pub(crate) fn failed(&self, id: &PluginId) {
        self.with(|book| book.entry(id.clone()).or_default().errors += 1);
    }

    /// Keeps `line` in `id`'s log, scrubbed of secrets; a line the
    /// scrubber cannot read is not kept.
    pub(crate) fn log(&self, id: &PluginId, line: &str) {
        let Some(line) = scrubbed(line) else {
            return;
        };
        self.with(|book| {
            let log = &mut book.entry(id.clone()).or_default().log;
            if log.len() >= LOG_LINES {
                log.pop_front();
            }
            log.push_back(line);
        });
    }
}

fn scrubbed(line: &str) -> Option<String> {
    thread_local! {
        static SCRUBBER: Option<crate::Scrubber> = crate::Scrubber::new().ok();
    }
    SCRUBBER.with(|scrubber| scrubber.as_ref()?.scrub(line, &[]).ok())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::Origin;

    fn id(name: &str) -> PluginId {
        PluginId {
            name: name.into(),
            origin: Origin::Home,
        }
    }

    #[test]
    fn times_go_in_buckets_and_give_a_p95() {
        let mut t = Times::default();
        assert_eq!(t.p95_ms(), None);
        for _ in 0..95 {
            t.add(Duration::from_micros(800));
        }
        for _ in 0..5 {
            t.add(Duration::from_millis(30));
        }
        assert_eq!(t.count, 100);
        assert_eq!(t.buckets[0], 95);
        assert_eq!(t.buckets[5], 5);
        assert_eq!(t.p95_ms(), Some(1));
        t.add(Duration::from_millis(30));
        assert_eq!(t.p95_ms(), Some(50));
        t.add(Duration::from_secs(1));
        assert_eq!(t.buckets[7], 1);
        assert_eq!(t.max, Duration::from_secs(1));
    }

    #[test]
    fn the_log_keeps_the_last_lines_scrubbed() {
        let book = StatsBook::new();
        for n in 0..LOG_LINES + 2 {
            book.log(&id("a"), &format!("line {n}"));
        }
        let log = book.get(&id("a")).unwrap().log;
        assert_eq!(log.len(), LOG_LINES);
        assert_eq!(log[0], "line 2");
        book.log(&id("a"), "token ghp_abcdefghijklmnopqrstuvwxyz0123456789");
        let last = book.get(&id("a")).unwrap().log.back().cloned().unwrap();
        assert!(
            !last.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
            "{last}"
        );
        assert!(book.get(&id("b")).is_none());
    }
}
