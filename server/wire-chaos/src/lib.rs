//! Network chaos for ProtoWire tests (dev only, never shipped).
//!
//! - `chaos_conn` faults the envelopes of any `Conn` (drop, dup, bounded
//!   reorder, delay, truncate, kill).
//! - `ChaosTransport` wraps a `Transport` so every dialed and accepted
//!   connection goes through `chaos_conn`, keeping the inner scheme.
//! - `ChaosIo` faults a byte stream (short reads and writes, stalls, a
//!   frame cut mid-way, a dead stream) under the framed transports.
//! - `ChaosCtl` is the test's handle: kill everything, partition, change
//!   or stop the faults, read the event log; `watchdog` (paused clock
//!   only, never a real-time budget) turns a hang into a failure that
//!   prints the seed and the last events.
//!
//! Every run is seeded (`seed_from_env`, `H7_CHAOS_SEED` replays one) and
//! draws from a SplitMix64 `Rng`, so a failing seed replays the same fault
//! sequence.
//!
//! Only nightly suites use this crate. Its own tests and the transport
//! fault suite (`tests/transports.rs`) are `#[ignore = "nightly"]`, except
//! a few millisecond seed and RNG checks and `tests/contract.rs` (the
//! wrappers with no faults pass h7-wire's transport contract). Run them all with
//! `cargo test -p h7-wire-chaos -- --ignored`; `H7_CHAOS_SEED=<seed>`
//! replays a failing run and `H7_CHAOS_SECS` sets the soak's length.
//!
//! Faults model Plan 3 Decision 9: transports are ordered and reliable.
//! `Faults::realistic` kills the connection after every drop, reorder or
//! truncate, as a real transport would; `Faults::raw` leaves them silent,
//! for tests that check the link detects broken transports.

mod conn;
mod ctl;
mod faults;
mod io;
mod rng;
mod transport;

pub use conn::chaos_conn;
pub use ctl::{ChaosCtl, DEFAULT_LOG_CAP, Dir, Event, PanicDump, REPORT_EVENTS, Stats, watchdog};
pub use faults::{Draw, Fault, Faults, IoDraw, IoFaults};
pub use io::ChaosIo;
pub use rng::{Rng, SEED_VAR, parse_seed, seed_from_env};
pub use transport::ChaosTransport;
