//! The replay ring: the debug records of the last ten minutes, kept in
//! memory for `debug.since` (`h7 debug --since 5m`) and `h7 bug` (contract
//! spec 8.5, decision 12). It is on by default and is one bounded buffer:
//! a record older than [`KEEP_MS`] goes, and so does the oldest record
//! while the ring holds more than [`MAX_BYTES`].
//!
//! A record is redacted before it gets here: the debug hub renders it as a
//! tap does (grant tokens, vault args and secret fields hidden), so the
//! ring never holds what a tap would not show.
//!
//! The ring keeps no clock: each call takes `now` (unix ms), so a test
//! moves time by hand.

use std::collections::VecDeque;

use h7_services_api::pb::debug as d;

/// How far back the ring keeps: ten minutes.
pub const KEEP_MS: u64 = 10 * 60 * 1000;
/// The most the ring holds, by [`size`].
pub const MAX_BYTES: usize = 64 << 20;
/// What a record costs besides its text: the struct and its queue slot.
const OVERHEAD: usize = 128;

/// What a record costs in the ring: its text and a fixed overhead.
pub fn size(r: &d::Record) -> usize {
    OVERHEAD
        + r.kind.len()
        + r.client.len()
        + r.name.len()
        + r.body.len()
        + r.thread.as_ref().map_or(0, String::len)
}

/// The debug records of the last [`KEEP_MS`], at most [`MAX_BYTES`].
pub struct Ring {
    records: VecDeque<(d::Record, usize)>,
    bytes: usize,
    keep_ms: u64,
    max_bytes: usize,
    /// Records dropped to stay under `max_bytes`, since the ring began.
    lost: u64,
}

impl Default for Ring {
    fn default() -> Ring {
        Ring::new(KEEP_MS, MAX_BYTES)
    }
}

impl Ring {
    /// A ring that keeps `keep_ms` back and at most `max_bytes`.
    pub fn new(keep_ms: u64, max_bytes: usize) -> Ring {
        Ring {
            records: VecDeque::new(),
            bytes: 0,
            keep_ms,
            max_bytes,
            lost: 0,
        }
    }

    /// Adds a record, then drops what is too old or over the cap.
    pub fn push(&mut self, record: d::Record, now: u64) {
        let n = size(&record);
        self.records.push_back((record, n));
        self.bytes += n;
        while self.bytes > self.max_bytes {
            let Some((_, n)) = self.records.pop_front() else {
                break;
            };
            self.bytes -= n;
            self.lost += 1;
        }
        self.expire(now);
    }

    /// Drops the records older than the ring keeps.
    pub fn expire(&mut self, now: u64) {
        let oldest = now.saturating_sub(self.keep_ms);
        while let Some((r, n)) = self.records.front() {
            if r.at >= oldest {
                break;
            }
            self.bytes -= n;
            self.records.pop_front();
        }
    }

    /// The records from `from` (unix ms) on, oldest first.
    pub fn since(&mut self, from: u64, now: u64) -> Vec<d::Record> {
        self.expire(now);
        let first = self.records.partition_point(|(r, _)| r.at < from);
        self.records
            .range(first..)
            .map(|(r, _)| r.clone())
            .collect()
    }

    /// What the ring holds now, for `debug.since`.
    pub fn held(&mut self, now: u64) -> d::Ring {
        self.expire(now);
        d::Ring {
            from: self.records.front().map(|(r, _)| r.at),
            records: self.records.len() as u64,
            bytes: self.bytes as u64,
            keep_ms: self.keep_ms,
            max_bytes: self.max_bytes as u64,
            lost: self.lost,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(at: u64, body: &str) -> d::Record {
        d::Record {
            at,
            kind: "in".into(),
            client: String::new(),
            name: String::new(),
            body: body.into(),
            link: None,
            thread: None,
        }
    }

    fn bodies(records: &[d::Record]) -> Vec<&str> {
        records.iter().map(|r| r.body.as_str()).collect()
    }

    #[test]
    fn records_older_than_ten_minutes_go() {
        let mut ring = Ring::default();
        let start = 1_000_000;
        ring.push(rec(start, "a"), start);
        ring.push(rec(start + 60_000, "b"), start + 60_000);
        // Ten minutes after the first, it is still held.
        assert_eq!(bodies(&ring.since(0, start + KEEP_MS)), ["a", "b"]);
        // A moment later it is gone; the second stays.
        let later = start + KEEP_MS + 1;
        assert_eq!(bodies(&ring.since(0, later)), ["b"]);
        let held = ring.held(later);
        assert_eq!(held.from, Some(start + 60_000));
        assert_eq!(held.records, 1);
        assert_eq!(held.keep_ms, KEEP_MS);
        // Nothing is held once all are too old, and the bytes come back.
        let held = ring.held(start + 60_000 + KEEP_MS + 1);
        assert_eq!((held.from, held.records, held.bytes), (None, 0, 0));
    }

    #[test]
    fn since_gives_the_records_from_a_time_on() {
        let mut ring = Ring::default();
        for (at, body) in [(10, "a"), (20, "b"), (30, "c")] {
            ring.push(rec(at, body), at);
        }
        assert_eq!(bodies(&ring.since(20, 30)), ["b", "c"]);
        assert_eq!(bodies(&ring.since(31, 30)), Vec::<&str>::new());
    }

    #[test]
    fn the_byte_cap_wins_over_the_time() {
        let one = size(&rec(0, "0123456789"));
        let mut ring = Ring::new(KEEP_MS, one * 3);
        for at in 0..5 {
            ring.push(rec(at, &format!("{at}123456789")), at);
        }
        // All are within ten minutes; only the newest three fit.
        assert_eq!(
            bodies(&ring.since(0, 5)),
            ["2123456789", "3123456789", "4123456789"]
        );
        let held = ring.held(5);
        assert_eq!(held.bytes as usize, one * 3);
        assert_eq!(held.lost, 2);
        assert!(held.bytes <= held.max_bytes);
    }
}
