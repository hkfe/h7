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
//!   is how many calls fail before it stops (default: all of them); a
//!   bare number is `panic` that many times.
//! - `H7_TEST_CLOCK`: the time, in milliseconds since the Unix epoch.
//! - `H7_TEST_SEED`: a number; [`seed_for`] mixes it with a name.
//!
//! Points: `kept.write`, `home.write`, `log.write`, `request.panic`,
//! `conn.write`.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// True in a build with the `testkit` feature.
pub const ON: bool = cfg!(feature = "testkit");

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
            Ok(())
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
    spec.split(',').find_map(|item| {
        let (name, rule) = item.trim().split_once('=')?;
        if name != point {
            return None;
        }
        let (kind, times) = match rule.split_once(':') {
            Some((kind, times)) => (kind, Some(times.parse::<u64>().ok()?)),
            None => match rule.parse::<u64>() {
                Ok(n) => ("panic", Some(n)),
                Err(_) => (rule, None),
            },
        };
        let kind = match kind {
            "enospc" => Kind::Enospc,
            "epipe" => Kind::Epipe,
            "pause" => Kind::Pause,
            "panic" => Kind::Panic,
            _ => return None,
        };
        times.is_none_or(|t| call <= t).then_some(kind)
    })
}

/// The OS's own "disk full" error.
fn disk_full() -> io::Error {
    #[cfg(windows)]
    const FULL: i32 = 112; // ERROR_DISK_FULL
    #[cfg(not(windows))]
    const FULL: i32 = 28; // ENOSPC
    io::Error::from_raw_os_error(FULL)
}

/// Says `point` was reached, then waits for the test to let it go.
fn pause(point: &str) {
    let dir = std::env::var_os("H7_HOME").map_or_else(std::env::temp_dir, PathBuf::from);
    let _ = std::fs::write(dir.join(format!("chaos.{point}.reached")), b"");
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
    {
        return UNIX_EPOCH + Duration::from_millis(ms);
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
    fn the_disk_full_error_is_the_os_s_own() {
        let e = disk_full();
        assert!(e.raw_os_error().is_some());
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
