//! Loud once (error codes spec 11). A problem's once key is its code, the
//! values of the fields its spec names in `once`, and the version of
//! whoever raised it. Two problems with the same key are one problem: the
//! first is heard in full, later ones only add to its count.
//!
//! [`OnceBook`] keeps the first and last time and the count per key, and
//! says when server.log is due one summary line ([`SUMMARY_MS`]). Times
//! are passed in, so a test can move the clock. [`heard`] says who hears
//! about a problem (spec 11.1).

use std::collections::BTreeMap;

use crate::{Fixer, Retry, Severity};

/// How long server.log waits before it hears again of a key whose count
/// grew (contract spec 8.1's rule, for every code).
pub const SUMMARY_MS: u64 = 5 * 60 * 1000;

/// H7's version: the raiser's version in the key of an `h7/` code.
pub const H7_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What makes two occurrences the same problem (spec 11.2).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OnceKey {
    code: String,
    /// The `once` fields' values, in the order `once` names them. A field
    /// the raise site did not fill is empty.
    values: Vec<String>,
    version: String,
}

impl OnceKey {
    /// The key of `code` raised by `version`, with the values `field`
    /// gives for each name in `once`.
    pub fn new(
        code: &str,
        once: &[&str],
        field: impl Fn(&str) -> Option<String>,
        version: &str,
    ) -> OnceKey {
        OnceKey {
            code: code.to_string(),
            values: once.iter().map(|f| field(f).unwrap_or_default()).collect(),
            version: version.to_string(),
        }
    }

    /// The key of an `h7/` code: `once` from its spec in the registry
    /// (none for a code the registry does not know).
    pub fn of(code: &str, field: impl Fn(&str) -> Option<String>, version: &str) -> OnceKey {
        let once = crate::global()
            .by_text(code)
            .map_or(&[] as &[&str], |s| s.once);
        OnceKey::new(code, once, field, version)
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn values(&self) -> &[String] {
        &self.values
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// A stable id for the key: the same on every run and every machine,
    /// so a notice raised with it updates the open one (spec 11.2).
    pub fn id(&self) -> String {
        let mut h = Fnv::default();
        h.part(&self.code);
        for v in &self.values {
            h.part(v);
        }
        h.part(&self.version);
        format!("once-{:016x}", h.0)
    }
}

/// FNV-1a, 64 bits. Each part is written with its length first, so no
/// two keys hash the same bytes.
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn part(&mut self, text: &str) {
        let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
        for b in len.to_le_bytes().iter().chain(text.as_bytes()) {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// What one occurrence asks of whoever records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// The first of its key: delivered as spec 11.1 says, and written to
    /// server.log in full.
    First,
    /// The count grew and the last summary is [`SUMMARY_MS`] old:
    /// server.log gets one line with the count.
    Summary(u64),
    /// Only counted.
    Counted,
}

/// How often a key was seen, and when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Count {
    pub count: u64,
    /// Milliseconds of the first and the last occurrence.
    pub first_ms: u64,
    pub last_ms: u64,
}

#[derive(Clone, Debug)]
struct Entry<T> {
    count: Count,
    /// When server.log last heard of it.
    summary_ms: u64,
    value: T,
}

/// The keys seen and their counts, each with a value of the keeper's own.
/// At most `cap` keys are kept; past it, a new key is only counted, apart
/// ([`OnceBook::over`]), and never heard.
#[derive(Clone, Debug)]
pub struct OnceBook<T> {
    keys: BTreeMap<OnceKey, Entry<T>>,
    cap: usize,
    over: u64,
}

impl<T> OnceBook<T> {
    /// An empty book that keeps at most `cap` keys.
    pub fn new(cap: usize) -> OnceBook<T> {
        OnceBook {
            keys: BTreeMap::new(),
            cap,
            over: 0,
        }
    }

    /// One occurrence of `key` at `now_ms`. The first keeps `value()`.
    pub fn record(&mut self, key: &OnceKey, now_ms: u64, value: impl FnOnce() -> T) -> Seen {
        if let Some(e) = self.keys.get_mut(key) {
            let c = &mut e.count;
            c.count = c.count.saturating_add(1);
            c.last_ms = c.last_ms.max(now_ms);
            if now_ms.saturating_sub(e.summary_ms) < SUMMARY_MS {
                return Seen::Counted;
            }
            e.summary_ms = now_ms;
            return Seen::Summary(c.count);
        }
        if self.keys.len() >= self.cap {
            self.over = self.over.saturating_add(1);
            return Seen::Counted;
        }
        let count = Count {
            count: 1,
            first_ms: now_ms,
            last_ms: now_ms,
        };
        let entry = Entry {
            count,
            summary_ms: now_ms,
            value: value(),
        };
        self.keys.insert(key.clone(), entry);
        Seen::First
    }

    /// The count of `key` and its value, if it is kept.
    pub fn get(&self, key: &OnceKey) -> Option<(Count, &T)> {
        self.keys.get(key).map(|e| (e.count, &e.value))
    }

    /// [`OnceBook::get`], with the value to change.
    pub fn get_mut(&mut self, key: &OnceKey) -> Option<(Count, &mut T)> {
        self.keys.get_mut(key).map(|e| (e.count, &mut e.value))
    }

    /// Every key kept, in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&OnceKey, Count, &T)> {
        self.keys.iter().map(|(k, e)| (k, e.count, &e.value))
    }

    /// [`OnceBook::iter`], with each value to change.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&OnceKey, Count, &mut T)> {
        self.keys
            .iter_mut()
            .map(|(k, e)| (k, e.count, &mut e.value))
    }

    /// Every value kept, to change.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.keys.values_mut().map(|e| &mut e.value)
    }

    /// Keeps only the keys `keep` is true for.
    pub fn retain(&mut self, mut keep: impl FnMut(&OnceKey) -> bool) {
        self.keys.retain(|k, _| keep(k));
    }

    /// Forgets every key, and the count past the cap: each is heard again
    /// the next time it happens.
    pub fn clear(&mut self) {
        self.keys.clear();
        self.over = 0;
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Occurrences of keys past the cap.
    pub fn over(&self) -> u64 {
        self.over
    }
}

/// Who hears about a problem (spec 11.1). server.log always gets the
/// first of a key in full; these are the places beside it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Heard {
    /// A `reply` intent to the window that asked.
    pub reply: bool,
    /// One Notice, its id the once key's.
    pub notice: bool,
    /// A `notify` intent with no caller, which goes to every window.
    pub notify: bool,
    /// The plugin's log and its `/plugin` row.
    pub plugin_log: bool,
    /// Whether later occurrences fold into the first. A problem answered
    /// to a caller never folds: whoever asked always gets an answer.
    pub folds: bool,
}

/// Who hears about a problem with `fixer` (after spec 6.4's rules),
/// `severity` and `retry`; `asked` when a window asked (a command, key,
/// button or call), not a timer, event or background work.
pub fn heard(fixer: Fixer, severity: Severity, retry: Retry, asked: bool) -> Heard {
    let mut h = Heard {
        folds: !asked,
        ..Heard::default()
    };
    match (fixer, asked) {
        (Fixer::Person, true) | (Fixer::H7, true) => h.reply = true,
        (Fixer::Person, false) if severity == Severity::Info => h.notify = true,
        (Fixer::Person, false) | (Fixer::H7, false) => h.notice = true,
        (Fixer::Author, true) => {
            h.reply = true;
            h.plugin_log = true;
        }
        (Fixer::Author, false) => {
            h.plugin_log = true;
            h.notice = true;
        }
        (Fixer::Nobody, true) => h.reply = retry != Retry::Auto,
        (Fixer::Nobody, false) => {}
    }
    h
}
