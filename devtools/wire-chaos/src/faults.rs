//! What can go wrong, and how often.

use std::time::Duration;

use crate::Rng;

/// Per-envelope fault rates for `chaos_conn` and `ChaosTransport`. Each
/// rate is a probability per envelope, per direction. Rates are drawn
/// independently (`Faults::draw`); when several fire for one envelope,
/// the first of kill, drop, truncate, reorder, dup, delay wins
/// (`Draw::fault`).
///
/// Every ProtoWire transport is ordered and reliable (Plan 3 Decision 9):
/// a real one never loses, reorders or cuts a frame inside a live
/// connection, it breaks the connection instead. `kill_after_violation`
/// models that: when set, each drop, reorder or truncate is followed by
/// killing the connection. When clear, the violation stays silent and the
/// link has to notice it on its own (liveness timeout, protocol error).
#[derive(Clone, Debug, PartialEq)]
pub struct Faults {
    pub drop: f64,
    pub dup: f64,
    pub reorder: f64,
    /// A reordered envelope is held back behind 1 to `reorder_depth` later ones.
    pub reorder_depth: usize,
    pub delay: f64,
    /// A delayed envelope waits a uniform time in `0..=max_delay`.
    pub max_delay: Duration,
    pub truncate: f64,
    pub kill: f64,
    pub kill_after_violation: bool,
}

impl Faults {
    /// No faults: the wrapper is transparent.
    pub fn none() -> Faults {
        Faults {
            drop: 0.0,
            dup: 0.0,
            reorder: 0.0,
            reorder_depth: 0,
            delay: 0.0,
            max_delay: Duration::ZERO,
            truncate: 0.0,
            kill: 0.0,
            kill_after_violation: true,
        }
    }

    /// What a reliable transport can really do: delay, duplicate across a
    /// reconnect (modelled as a dup), and break. Every drop, reorder or
    /// truncate kills the connection right after.
    pub fn realistic() -> Faults {
        Faults {
            drop: 0.005,
            dup: 0.01,
            reorder: 0.005,
            reorder_depth: 4,
            delay: 0.05,
            max_delay: Duration::from_millis(20),
            truncate: 0.002,
            kill: 0.001,
            kill_after_violation: true,
        }
    }

    /// Silent contract violations: lost, reordered and cut envelopes on a
    /// connection that stays up. Use with a short `ack_timeout` to check
    /// the link detects them and recovers after a reconnect.
    pub fn raw() -> Faults {
        Faults {
            drop: 0.01,
            dup: 0.01,
            reorder: 0.02,
            reorder_depth: 4,
            delay: 0.05,
            max_delay: Duration::from_millis(20),
            truncate: 0.005,
            kill: 0.001,
            kill_after_violation: false,
        }
    }

    /// True when no fault can fire.
    pub fn is_none(&self) -> bool {
        self.drop <= 0.0
            && self.dup <= 0.0
            && (self.reorder <= 0.0 || self.reorder_depth == 0)
            && (self.delay <= 0.0 || self.max_delay.is_zero())
            && self.truncate <= 0.0
            && self.kill <= 0.0
    }

    /// One envelope's draws. Always takes the same number of values from
    /// `rng` (eight), whatever the rates, so a seed replays the same
    /// sequence even when a test changes one rate.
    pub fn draw(&self, rng: &mut Rng) -> Draw {
        let kill = rng.chance(self.kill);
        let drop = rng.chance(self.drop);
        let truncate = rng.chance(self.truncate);
        let reorder = rng.chance(self.reorder) && self.reorder_depth > 0;
        let behind = rng.range(1, self.reorder_depth.max(1) as u64);
        let dup = rng.chance(self.dup);
        let delayed = rng.chance(self.delay);
        let max_ns = u64::try_from(self.max_delay.as_nanos()).unwrap_or(u64::MAX);
        let wait = Duration::from_nanos(rng.range(0, max_ns));
        Draw {
            kill,
            drop,
            truncate,
            reorder: reorder.then_some(behind as usize),
            dup,
            delay: (delayed && !self.max_delay.is_zero()).then_some(wait),
        }
    }
}

impl Default for Faults {
    fn default() -> Faults {
        Faults::none()
    }
}

/// One envelope's independent draws (see `Faults::draw`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draw {
    pub kill: bool,
    pub drop: bool,
    pub truncate: bool,
    /// Held behind this many later envelopes.
    pub reorder: Option<usize>,
    pub dup: bool,
    pub delay: Option<Duration>,
}

impl Draw {
    /// The one fault applied: kill, drop, truncate, reorder, dup, delay,
    /// the first that fired.
    pub fn fault(&self) -> Option<Fault> {
        if self.kill {
            Some(Fault::Kill)
        } else if self.drop {
            Some(Fault::Drop)
        } else if self.truncate {
            Some(Fault::Truncate)
        } else if self.reorder.is_some() {
            Some(Fault::Reorder)
        } else if self.dup {
            Some(Fault::Dup)
        } else {
            self.delay.map(Fault::Delay)
        }
    }
}

/// A fault that hit one envelope (or one byte-stream operation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fault {
    /// Lost. Also logged for envelopes swallowed by a partition.
    Drop,
    /// Delivered twice.
    Dup,
    /// Held back behind later envelopes.
    Reorder,
    Delay(Duration),
    /// Cut short: the receiver gets an `h7/wire_bad_frame` error.
    Truncate,
    /// The connection was killed.
    Kill,
    /// A byte-stream write or read was split into a shorter one (`ChaosIo`).
    Split,
}

/// Per-operation fault rates for `ChaosIo` (byte streams).
#[derive(Clone, Debug, PartialEq)]
pub struct IoFaults {
    /// A write or read moves only part of its buffer (legal for a byte
    /// stream; framing code must loop).
    pub split: f64,
    /// An operation waits a uniform time in `0..=max_stall` first.
    pub stall: f64,
    pub max_stall: Duration,
    /// A write sends only part of its buffer, then the stream is killed:
    /// the peer reads a frame cut in the middle, then end of stream.
    pub truncate: f64,
    /// The stream is killed before the operation.
    pub kill: f64,
}

impl IoFaults {
    pub fn none() -> IoFaults {
        IoFaults {
            split: 0.0,
            stall: 0.0,
            max_stall: Duration::ZERO,
            truncate: 0.0,
            kill: 0.0,
        }
    }

    pub fn realistic() -> IoFaults {
        IoFaults {
            split: 0.2,
            stall: 0.05,
            max_stall: Duration::from_millis(20),
            truncate: 0.002,
            kill: 0.001,
        }
    }

    /// Five draws per operation, whatever the rates.
    pub fn draw(&self, rng: &mut Rng) -> IoDraw {
        let kill = rng.chance(self.kill);
        let truncate = rng.chance(self.truncate);
        let split = rng.chance(self.split);
        let stalled = rng.chance(self.stall);
        let max_ns = u64::try_from(self.max_stall.as_nanos()).unwrap_or(u64::MAX);
        let wait = Duration::from_nanos(rng.range(0, max_ns));
        IoDraw {
            kill,
            truncate,
            split,
            stall: (stalled && !self.max_stall.is_zero()).then_some(wait),
        }
    }
}

impl Default for IoFaults {
    fn default() -> IoFaults {
        IoFaults::none()
    }
}

/// One byte-stream operation's draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IoDraw {
    pub kill: bool,
    pub truncate: bool,
    pub split: bool,
    pub stall: Option<Duration>,
}
