//! The per-repository watchers behind `Git:Watch`.
//!
//! One thread looks at every watched repository each tick. It takes each
//! one's [`Fingerprint`] (a few `stat`s of `HEAD`, the index, the branch
//! and its upstream's refs:
//! cheap, and it works on every platform and file system without a native
//! watcher) and runs `git status` when:
//! - the fingerprint changed, 300 ms after the change was seen, so a burst
//!   of writes (a commit, a rebase step) costs one run;
//! - a turn ended in a thread there, debounced the same way;
//! - 30 s passed since the last run, for what the fingerprint cannot see
//!   (edits to files) when no turn ends.
//!
//! A run happens off that thread, one at a time per repository; a change
//! seen during a run is run again after it. A failed run keeps the last
//! value. A repository no one holds a value of is dropped at the next
//! tick, and the thread ends with the last one.

use std::time::{Duration, Instant};

use tokio::sync::watch as live;

use super::layout::{Fingerprint, Layout};
use super::{Git, GitStatus, Repos};

/// The watchers' intervals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How often fingerprints are taken.
    pub tick: Duration,
    /// How long after a change the run waits, gathering more.
    pub debounce: Duration,
    /// The longest time between two runs.
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            tick: Duration::from_millis(100),
            debounce: Duration::from_millis(300),
            poll: Duration::from_secs(30),
        }
    }
}

/// When a repository's next run is due.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schedule {
    /// The earliest time a change asked for a run.
    due_at: Option<Instant>,
    /// When the last run started.
    last: Option<Instant>,
}

impl Schedule {
    /// A run is wanted at `at`, or sooner if one is already wanted.
    pub fn want(&mut self, at: Instant) {
        self.due_at = Some(self.due_at.map_or(at, |t| t.min(at)));
    }

    /// Whether a run is due at `now`: asked for, or `poll` since the last.
    pub fn due(&self, now: Instant, poll: Duration) -> bool {
        let asked = self.due_at.is_some_and(|t| now >= t);
        let stale = self.last.is_none_or(|last| now >= last + poll);
        asked || stale
    }

    /// A run started at `now`: what was asked so far is covered.
    pub fn ran(&mut self, now: Instant) {
        self.due_at = None;
        self.last = Some(now);
    }
}

/// One watched repository.
pub struct Repo {
    layout: Layout,
    value: live::Sender<Option<GitStatus>>,
    schedule: Schedule,
    fingerprint: Fingerprint,
    running: bool,
}

impl Repo {
    /// The upstream the last value named, for the fingerprint.
    fn upstream(&self) -> Option<String> {
        (self.value.borrow().as_ref()).and_then(|s| s.upstream.clone())
    }
}

/// Every watched repository, and whether the thread runs.
#[derive(Default)]
pub struct Watchers {
    pub(super) repos: Repos,
    pub(super) ticking: bool,
}

fn key(layout: &Layout) -> String {
    h7_core::folder_key(&layout.root)
}

impl Watchers {
    /// A value of `layout`'s repository, its watcher made if needed; and
    /// whether the thread must start.
    pub fn watch(&mut self, layout: Layout) -> (live::Receiver<Option<GitStatus>>, bool) {
        let now = Instant::now();
        let repo = self.repos.entry(key(&layout)).or_insert_with(|| {
            let mut schedule = Schedule::default();
            // The first value as soon as the thread looks.
            schedule.want(now);
            Repo {
                fingerprint: layout.fingerprint(None),
                layout,
                value: live::channel(None).0,
                schedule,
                running: false,
            }
        });
        let value = repo.value.subscribe();
        let start = !self.ticking;
        self.ticking = true;
        (value, start)
    }

    /// Whether `layout`'s watcher has seen the disk as it is now and has
    /// no run going or due: nothing but a turn end or the poll runs it.
    #[cfg(test)]
    pub fn settled(&self, layout: &Layout) -> bool {
        self.repos.get(&key(layout)).is_some_and(|repo| {
            let now = repo.layout.fingerprint(repo.upstream().as_deref());
            !repo.running && repo.schedule.due_at.is_none() && repo.fingerprint == now
        })
    }

    /// `status` is `layout`'s now, if anyone watches it.
    pub fn publish(&mut self, layout: &Layout, status: Option<GitStatus>) {
        if let Some(repo) = self.repos.get(&key(layout)) {
            repo.value.send_if_modified(|value| {
                let changed = *value != status;
                *value = status;
                changed
            });
        }
    }

    /// Something changed `layout`'s repository: a run after `debounce`.
    pub fn poke(&mut self, layout: &Layout, debounce: Duration) {
        if let Some(repo) = self.repos.get_mut(&key(layout)) {
            repo.schedule.want(Instant::now() + debounce);
        }
    }
}

impl Git {
    /// The watchers' thread: ticks until no repository is watched.
    pub(super) fn tick_until_unwatched(&self) {
        let timing = self.timing;
        loop {
            std::thread::sleep(timing.tick);
            // Fingerprints are taken without the lock: a slow disk must not
            // hold up `watch` and `status`.
            let layouts: Vec<(String, Layout, Option<String>)> = {
                let mut watchers = self.lock();
                (watchers.repos).retain(|_, repo| repo.value.receiver_count() > 0);
                if watchers.repos.is_empty() {
                    watchers.ticking = false;
                    return;
                }
                (watchers.repos.iter())
                    .map(|(k, repo)| (k.clone(), repo.layout.clone(), repo.upstream()))
                    .collect()
            };
            let prints: Vec<(String, Fingerprint)> = (layouts.into_iter())
                .map(|(k, layout, upstream)| (k, layout.fingerprint(upstream.as_deref())))
                .collect();
            let now = Instant::now();
            let mut due = Vec::new();
            {
                let mut watchers = self.lock();
                for (k, print) in prints {
                    let Some(repo) = watchers.repos.get_mut(&k) else {
                        continue;
                    };
                    if repo.fingerprint != print {
                        repo.fingerprint = print;
                        repo.schedule.want(now + timing.debounce);
                    }
                    if !repo.running && repo.schedule.due(now, timing.poll) {
                        repo.running = true;
                        repo.schedule.ran(now);
                        due.push(repo.layout.clone());
                    }
                }
            }
            for layout in due {
                let (git, moved) = (self.clone(), layout.clone());
                let spawned = std::thread::Builder::new()
                    .name("h7-git-status".to_string())
                    .spawn(move || git.run_watcher(&moved));
                if spawned.is_err() {
                    // No thread to spare: run here, late rather than never.
                    self.run_watcher(&layout);
                }
            }
        }
    }

    /// One run of a watcher: its value updates unless git failed.
    fn run_watcher(&self, layout: &Layout) {
        let read = if Layout::find(&layout.root).as_ref() == Some(layout) {
            self.read(layout).map(Some)
        } else {
            // The repository went (deleted, or no longer one).
            Ok(None)
        };
        let mut watchers = self.lock();
        if let Ok(status) = read {
            watchers.publish(layout, status);
        }
        if let Some(repo) = watchers.repos.get_mut(&key(layout)) {
            repo.running = false;
        }
    }
}
