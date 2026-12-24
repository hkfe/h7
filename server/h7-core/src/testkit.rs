//! Test hooks for chaos tests: injected faults, a fixed clock and seeded
//! randomness. Only a build with the `testkit` feature reads them; in any
//! other build (every release) each function is what it would be without
//! them: no fault, the system clock, no seed.
//!
//! - `H7_CHAOS`: faults by point, comma separated, `point=kind[:times]`:
//!   `kept.write=enospc:3,log.write=enospc,kept.write=pause,request.panic=1,conn.write=epipe`.
//!   Kinds: `enospc` (the disk is full: the OS's own error), `epipe` (the
//!   other end is gone), `pause` (writes `<H7_HOME>/chaos.<point>.reached`,
//!   then waits until `chaos.<point>.go` exists there), `panic`. `times`
//!   is how many calls fail before it stops (default: all of them), or
//!   `a-b`, calls `a` to `b` (from 1); a bare number is `panic` that many
//!   times. A `pause` let go goes on to the point's next fault due on that
//!   call, if any: `chats.write=pause:1-1,chats.write=enospc:1-1` waits,
//!   then fails.
//! - `H7_TEST_CLOCK`: the time, in milliseconds since the Unix epoch.
//! - `H7_TEST_SEED`: a number; [`seed_for`] mixes it with a name.
//!
//! Points: `kept.write`, `kept.rename`, `home.write`, `chats.write`, `store.write`,
//! `log.write`, `request.panic`, `conn.write`, `launch.lookup`, `agents.start`,
//! `hub.carry_mode` (a mode carried to another agent), `hub.user` (a message
//! of the user, before it is in the thread's transcript), `hub.settled` (a
//! thread that changed agent is on its new chat, before its record is saved)
//! and `hub.move_chat` (after that, before its name and pin move to the chat).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// True in a build with the `testkit` feature.
pub const ON: bool = cfg!(feature = "testkit");

static HOME: OnceLock<PathBuf> = OnceLock::new();

/// The H7 home `pause` writes its markers in (the server's, resolved).
pub fn set_home(home: &Path) {
    let _ = HOME.set(home.to_path_buf());
}

/// What `H7_CHAOS` asks of `point` now, if anything (counted: a fault
/// asked for `n` times fires on the first `n` calls).
pub fn fault(point: &'static str) -> io::Result<()> {
    if !ON {
        return Ok(());
    }
    let Ok(spec) = std::env::var("H7_CHAOS") else {
        return Ok(());
    };
    static CALLS: Mutex<Option<HashMap<&'static str, u64>>> = Mutex::new(None);
    let call = {
        let mut calls = CALLS.lock().unwrap_or_else(|p| p.into_inner());
        let n = calls
            .get_or_insert_with(HashMap::new)
            .entry(point)
            .or_insert(0);
        *n += 1;
        *n
    };
    match due(&spec, point, call) {
        None => Ok(()),
        Some(Kind::Enospc) => Err(disk_full()),
        Some(Kind::Epipe) => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
        Some(Kind::Panic) => panic!("H7_CHAOS: {point}"),
        Some(Kind::Pause) => {
            pause(point);
            match due_after_pause(&spec, point, call) {
                Some(Kind::Enospc) => Err(disk_full()),
                Some(Kind::Epipe) => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
                Some(Kind::Panic) => panic!("H7_CHAOS: {point}"),
                Some(Kind::Pause) | None => Ok(()),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Enospc,
    Epipe,
    Pause,
    Panic,
}

/// The fault `spec` asks of `point` on its `call`th call (from 1).
fn due(spec: &str, point: &str, call: u64) -> Option<Kind> {
    due_where(spec, point, call, true)
}

/// [`due`] once a `pause` on that call is let go: the next fault, not
/// another pause.
fn due_after_pause(spec: &str, point: &str, call: u64) -> Option<Kind> {
    due_where(spec, point, call, false)
}

fn due_where(spec: &str, point: &str, call: u64, pauses: bool) -> Option<Kind> {
    spec.split(',').find_map(|item| {
        let (name, rule) = item.trim().split_once('=')?;
        if name != point {
            return None;
        }
        let (kind, calls) = match rule.split_once(':') {
            Some((kind, times)) => (kind, Some(calls(times)?)),
            None => match rule.parse::<u64>() {
                Ok(n) => ("panic", Some((1, n))),
                Err(_) => (rule, None),
            },
        };
        let kind = match kind {
            "enospc" => Kind::Enospc,
            "epipe" => Kind::Epipe,
            "pause" if pauses => Kind::Pause,
            "panic" => Kind::Panic,
            _ => return None,
        };
        calls
            .is_none_or(|(from, to)| (from..=to).contains(&call))
            .then_some(kind)
    })
}

/// The calls `n` (1 to n) or `a-b` (a to b) name.
fn calls(text: &str) -> Option<(u64, u64)> {
    match text.split_once('-') {
        Some((from, to)) => Some((from.parse().ok()?, to.parse().ok()?)),
        None => Some((1, text.parse().ok()?)),
    }
}

/// The OS's own "disk full" error.
fn disk_full() -> io::Error {
    #[cfg(windows)]
    const FULL: i32 = 112; // ERROR_DISK_FULL
    #[cfg(not(windows))]
    const FULL: i32 = 28; // ENOSPC
    io::Error::from_raw_os_error(FULL)
}

/// Says `point` was reached, then waits for the test to let it go. A
/// test that asks for a pause where there is no home to say so in is
/// wrong: that panics rather than wait for ever.
fn pause(point: &str) {
    let Some(dir) = HOME.get() else {
        panic!("H7_CHAOS: {point}=pause before the home is known");
    };
    let reached = dir.join(format!("chaos.{point}.reached"));
    if let Err(e) = std::fs::write(&reached, b"") {
        panic!("H7_CHAOS: cannot write {}: {e}", reached.display());
    }
    let go = dir.join(format!("chaos.{point}.go"));
    while !go.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The time: `H7_TEST_CLOCK` in a testkit build, else the system's.
pub fn now() -> SystemTime {
    if ON
        && let Some(ms) = std::env::var("H7_TEST_CLOCK")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        && let Some(at) = UNIX_EPOCH.checked_add(Duration::from_millis(ms))
    {
        return at;
    }
    SystemTime::now()
}

/// A seed for `name` (a plugin) from `H7_TEST_SEED`, in a testkit build.
pub fn seed_for(name: &str) -> Option<u64> {
    if !ON {
        return None;
    }
    let seed = std::env::var("H7_TEST_SEED").ok()?.parse::<u64>().ok()?;
    Some(mix(seed, name))
}

/// FNV-1a over the seed and the name: the same pair, the same number.
fn mix(seed: u64, name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in seed.to_le_bytes().iter().chain(name.as_bytes()) {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faults_fire_as_asked() {
        let spec = "kept.write=enospc:2, log.write=epipe,conn.write=pause,request.panic=1";
        assert_eq!(due(spec, "kept.write", 1), Some(Kind::Enospc));
        assert_eq!(due(spec, "kept.write", 2), Some(Kind::Enospc));
        assert_eq!(due(spec, "kept.write", 3), None);
        assert_eq!(due(spec, "log.write", 99), Some(Kind::Epipe));
        assert_eq!(due(spec, "conn.write", 1), Some(Kind::Pause));
        assert_eq!(due(spec, "request.panic", 1), Some(Kind::Panic));
        assert_eq!(due(spec, "request.panic", 2), None);
        assert_eq!(due(spec, "home.write", 1), None);
        assert_eq!(due("kept.write=melt", "kept.write", 1), None);
        assert_eq!(due("kept.write=enospc:x", "kept.write", 1), None);
    }

    #[test]
    fn a_range_fires_on_those_calls_only() {
        let spec = "kept.write=enospc:2-3";
        assert_eq!(due(spec, "kept.write", 1), None);
        assert_eq!(due(spec, "kept.write", 2), Some(Kind::Enospc));
        assert_eq!(due(spec, "kept.write", 3), Some(Kind::Enospc));
        assert_eq!(due(spec, "kept.write", 4), None);
        assert_eq!(due("kept.write=enospc:2-x", "kept.write", 2), None);
    }

    #[test]
    fn a_pause_let_go_goes_on_to_the_next_fault() {
        let spec = "chats.write=pause:1-1,chats.write=enospc:1-1";
        assert_eq!(due(spec, "chats.write", 1), Some(Kind::Pause));
        assert_eq!(due_after_pause(spec, "chats.write", 1), Some(Kind::Enospc));
        assert_eq!(due_after_pause(spec, "chats.write", 2), None);
        assert_eq!(due_after_pause("x=pause", "x", 1), None);
    }

    #[test]
    fn bare_numbers_panic_that_many_times_and_zero_never() {
        assert_eq!(
            due("request.panic=3", "request.panic", 3),
            Some(Kind::Panic)
        );
        assert_eq!(due("request.panic=3", "request.panic", 4), None);
        assert_eq!(due("request.panic=0", "request.panic", 1), None);
        assert_eq!(due("kept.write=enospc:0", "kept.write", 1), None);
    }

    #[test]
    fn the_disk_full_error_is_the_os_s_own() {
        let e = disk_full();
        assert_eq!(e.raw_os_error(), Some(if cfg!(windows) { 112 } else { 28 }));
        if cfg!(unix) {
            assert_eq!(e.kind(), io::ErrorKind::StorageFull);
        }
    }

    #[test]
    fn seeds_are_stable_and_differ_by_name() {
        assert_eq!(mix(7, "motion"), mix(7, "motion"));
        assert_ne!(mix(7, "motion"), mix(7, "chats"));
        assert_ne!(mix(7, "motion"), mix(8, "motion"));
    }

    // Without the feature nothing is read: a release ignores the variables.
    #[cfg(not(feature = "testkit"))]
    #[test]
    fn without_the_feature_nothing_fires() {
        assert!(fault("kept.write").is_ok());
        assert_eq!(seed_for("x"), None);
        let before = SystemTime::now();
        assert!(now() >= before);
    }
}
