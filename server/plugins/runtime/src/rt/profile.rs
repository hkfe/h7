//! Profiling per VM (design spec 7.1, read by `/plugins` → Profile in
//! 15.6): how long the VM took to make and its plugin to load, what
//! loaded it, every entry's count, p95 and max, its heap, and its
//! recomputes per second.
//!
//! An entry is named by what ran (`command:/usage`), or by its kind
//! (`event`) when the host gave no name. Loading is kept apart from the
//! calls. An entry's p95 is over its last [`SAMPLES`] runs, and the
//! plugin's p95 over its last [`SAMPLES`] runs of any entry; counts and
//! maxes are over all of them.
//!
//! Host work done for the plugin (`reply`, `export`) keeps its own row
//! but stays out of the plugin's calls, p95 and max: it is short and
//! frequent, and would hide the plugin's own runs. A `mirror` entry is
//! counted, since the Computeds it flushes are the plugin's.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// Runs kept per entry, and per plugin, for a p95.
pub const SAMPLES: usize = 256;
/// The window recomputes per second are counted over.
const RATE_WINDOW: Duration = Duration::from_secs(1);
/// Entries kept in that window: a VM busier than this undercounts.
const RATE_KEPT: usize = 1024;

/// The 95th percentile (nearest rank) of `samples`; zero when empty.
pub fn p95(samples: &mut [Duration]) -> Duration {
    if samples.is_empty() {
        return Duration::ZERO;
    }
    samples.sort_unstable();
    let rank = (samples.len() * 95).div_ceil(100);
    samples[rank.max(1) - 1]
}

#[derive(Debug, Default)]
struct Stat {
    /// Host work, kept out of the plugin's totals.
    host: bool,
    count: u64,
    max: Duration,
    /// Time spent in it in all.
    total: Duration,
    recent: VecDeque<Duration>,
}

/// One VM's profile, kept by the VM as it runs.
#[derive(Debug)]
pub(crate) struct Profile {
    created: Duration,
    load: Duration,
    trigger: Option<String>,
    entries: BTreeMap<String, Stat>,
    /// The plugin's last runs of any entry, newest last.
    recent: VecDeque<Duration>,
    recomputes: u64,
    /// Recomputes per entry that had any, newest last.
    rate: VecDeque<(Instant, u64)>,
}

impl Profile {
    pub fn new(created: Duration) -> Profile {
        Profile {
            created,
            load: Duration::ZERO,
            trigger: None,
            entries: BTreeMap::new(),
            recent: VecDeque::new(),
            recomputes: 0,
            rate: VecDeque::new(),
        }
    }

    pub fn trigger(&mut self, trigger: String) {
        self.trigger = Some(trigger);
    }

    /// Keeps one entry that took `took`; a load entry adds to the load
    /// time, and a `host` one keeps its row only. `recomputes` is the
    /// VM's total so far.
    pub fn record(
        &mut self,
        name: &str,
        load: bool,
        host: bool,
        took: Duration,
        recomputes: u64,
        now: Instant,
    ) {
        if load {
            self.load += took;
        } else {
            let stat = self.entries.entry(name.to_string()).or_default();
            stat.host = host;
            stat.count += 1;
            stat.max = stat.max.max(took);
            stat.total = stat.total.saturating_add(took);
            keep(&mut stat.recent, took);
            if !host {
                keep(&mut self.recent, took);
            }
        }
        let new = recomputes.saturating_sub(self.recomputes);
        self.recomputes = self.recomputes.max(recomputes);
        if new > 0 {
            if self.rate.len() == RATE_KEPT {
                self.rate.pop_front();
            }
            self.rate.push_back((now, new));
        }
        while (self.rate.front()).is_some_and(|(at, _)| now.duration_since(*at) >= RATE_WINDOW) {
            self.rate.pop_front();
        }
    }

    /// What the profile holds at `now`, with the VM's heap.
    pub fn report(&self, plugin: &str, heap: usize, now: Instant) -> Report {
        let mut entries: Vec<EntryReport> = (self.entries.iter())
            .map(|(name, stat)| {
                let mut recent: Vec<Duration> = stat.recent.iter().copied().collect();
                EntryReport {
                    name: name.clone(),
                    count: stat.count,
                    p95: p95(&mut recent),
                    max: stat.max,
                    total: stat.total,
                }
            })
            .collect();
        // Slowest first, by p95, then max, then name.
        entries.sort_by(|a, b| (b.p95, b.max, &a.name).cmp(&(a.p95, a.max, &b.name)));
        let own = || self.entries.values().filter(|stat| !stat.host);
        let per_second = (self.rate.iter())
            .filter(|(at, _)| now.duration_since(*at) < RATE_WINDOW)
            .map(|(_, n)| n)
            .sum();
        Report {
            plugin: plugin.to_string(),
            created: self.created,
            load: self.load,
            trigger: self.trigger.clone(),
            calls: own().map(|stat| stat.count).sum(),
            p95: p95(&mut self.recent.iter().copied().collect::<Vec<_>>()),
            max: own().map(|stat| stat.max).max().unwrap_or_default(),
            total: own().map(|stat| stat.total).sum(),
            heap,
            recomputes: self.recomputes,
            per_second,
            entries,
        }
    }
}

/// Pushes `took` onto `recent`, dropping the oldest past [`SAMPLES`].
fn keep(recent: &mut VecDeque<Duration>, took: Duration) {
    if recent.len() == SAMPLES {
        recent.pop_front();
    }
    recent.push_back(took);
}

/// A plugin's row in Profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub plugin: String,
    /// The time its VM took to make.
    pub created: Duration,
    /// The time its files took to load.
    pub load: Duration,
    /// What loaded it (`start (eager)`, `command:/usage`), once known.
    pub trigger: Option<String>,
    /// Entries run, not counting loads or host work.
    pub calls: u64,
    /// Over the plugin's last runs, of any entry but host work.
    pub p95: Duration,
    /// Over all its entries but host work.
    pub max: Duration,
    /// Time spent in all its entries but host work, for sorting by total.
    pub total: Duration,
    /// The bytes its heap holds.
    pub heap: usize,
    /// Computeds, `ForValues` and `ForPairs` runs, in all.
    pub recomputes: u64,
    /// Those in the last second.
    pub per_second: u64,
    /// Each entry, slowest first.
    pub entries: Vec<EntryReport>,
}

/// One entry of a plugin, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryReport {
    pub name: String,
    pub count: u64,
    pub p95: Duration,
    pub max: Duration,
    /// Time spent in it in all, for "slowest handlers".
    pub total: Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn p95_is_the_nearest_rank() {
        let mut samples: Vec<Duration> = (1..=100).rev().map(ms).collect();
        assert_eq!(p95(&mut samples), ms(95));
        assert_eq!(p95(&mut [ms(7)]), ms(7));
        assert_eq!(p95(&mut [ms(1), ms(9)]), ms(9));
        assert_eq!(p95(&mut []), Duration::ZERO);
    }

    #[test]
    fn p95_keeps_the_last_runs_but_max_and_count_keep_all() {
        let now = Instant::now();
        let mut profile = Profile::new(ms(1));
        profile.record("event", false, false, ms(500), 0, now);
        for _ in 0..SAMPLES {
            profile.record("event", false, false, ms(2), 0, now);
        }
        let report = profile.report("a", 0, now);
        let event = &report.entries[0];
        assert_eq!(event.count, SAMPLES as u64 + 1);
        assert_eq!(event.max, ms(500));
        assert_eq!(event.p95, ms(2));
        assert_eq!(event.total, ms(500 + 2 * SAMPLES as u64));
    }

    #[test]
    fn entries_sort_by_p95_then_max_then_name() {
        let now = Instant::now();
        let mut profile = Profile::new(ms(1));
        // 19 runs at the p95 and one at the max.
        for (name, p95, max) in [("b", 5, 7), ("c", 5, 9), ("a", 5, 9), ("d", 8, 8)] {
            for _ in 0..19 {
                profile.record(name, false, false, ms(p95), 0, now);
            }
            profile.record(name, false, false, ms(max), 0, now);
        }
        let report = profile.report("p", 0, now);
        let seen: Vec<(&str, Duration, Duration)> = (report.entries.iter())
            .map(|e| (e.name.as_str(), e.p95, e.max))
            .collect();
        assert_eq!(
            seen,
            [
                ("d", ms(8), ms(8)),
                ("a", ms(5), ms(9)),
                ("c", ms(5), ms(9)),
                ("b", ms(5), ms(7)),
            ]
        );
    }

    #[test]
    fn the_plugin_p95_is_over_its_last_runs_of_any_entry() {
        let now = Instant::now();
        let mut profile = Profile::new(ms(1));
        for _ in 0..SAMPLES {
            profile.record("command:/usage", false, false, ms(50), 0, now);
        }
        for _ in 0..1000 {
            profile.record("event", false, false, ms(1), 0, now);
        }
        let report = profile.report("a", 0, now);
        assert_eq!(report.entries[0].p95, ms(50));
        assert_eq!(report.p95, ms(1));
        assert_eq!(report.max, ms(50));
        assert_eq!(report.calls, SAMPLES as u64 + 1000);
    }

    #[test]
    fn recomputes_leave_the_rate_after_a_second() {
        let start = Instant::now();
        let mut profile = Profile::new(ms(1));
        profile.record("event", false, false, ms(1), 4, start);
        profile.record("event", false, false, ms(1), 6, start + ms(500));
        assert_eq!(profile.report("a", 0, start + ms(600)).per_second, 6);
        let later = profile.report("a", 0, start + ms(1200));
        assert_eq!(later.per_second, 2);
        assert_eq!(later.recomputes, 6);
        assert_eq!(profile.report("a", 0, start + ms(1600)).per_second, 0);
    }

    #[test]
    fn host_entries_keep_a_row_but_stay_out_of_the_totals() {
        let now = Instant::now();
        let mut profile = Profile::new(ms(1));
        for _ in 0..10 {
            profile.record("command:/usage", false, false, ms(40), 0, now);
        }
        for _ in 0..1000 {
            profile.record("reply", false, true, Duration::ZERO, 0, now);
            profile.record("export", false, true, ms(90), 0, now);
        }
        let report = profile.report("a", 0, now);
        assert_eq!(report.calls, 10);
        assert_eq!(report.p95, ms(40));
        assert_eq!(report.max, ms(40));
        assert_eq!(report.total, ms(400));
        let count = |name: &str| {
            (report.entries.iter())
                .find(|e| e.name == name)
                .map(|e| e.count)
        };
        assert_eq!(count("reply"), Some(1000));
        assert_eq!(count("export"), Some(1000));
    }

    #[test]
    fn loads_are_not_calls() {
        let now = Instant::now();
        let mut profile = Profile::new(ms(1));
        profile.record("load", true, false, ms(3), 0, now);
        profile.record("load", true, false, ms(4), 0, now);
        let report = profile.report("a", 0, now);
        assert_eq!(report.load, ms(7));
        assert_eq!(report.calls, 0);
        assert_eq!(report.total, Duration::ZERO);
        assert!(report.entries.is_empty());
    }
}
