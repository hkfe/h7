//! The v2 service hosts (design spec 5): what `h7:GetService` hands a
//! plugin, one module per service.
//!
//! The host traits come from h7-api (M1.4). Until that crate lands here,
//! [`api`] holds the same traits as a stand-in. Nothing calls the hosts
//! yet: the per-plugin VM runtime (M3.1) wires them up.

// Wired up by M3.1; until then only the tests use these.
#![cfg_attr(not(test), allow(dead_code))]

pub mod api;
pub mod log;
pub mod tasks;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Server time in Unix milliseconds. Tasks and Log read it, so a test
/// (and later `H7Test.Clock`) can move time by hand.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        now.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }
}

/// A clock that moves only when told to.
#[derive(Clone, Default)]
pub struct FakeClock(Arc<AtomicU64>);

impl FakeClock {
    pub fn at(ms: u64) -> Self {
        Self(Arc::new(AtomicU64::new(ms)))
    }

    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Whether `text` starts with an error code, `owner/name: ...`; the code.
fn leading_code(text: &str) -> Option<&str> {
    let code = text.split(':').next()?.trim();
    let (owner, name) = code.split_once('/')?;
    let owner_ok = !owner.is_empty()
        && (owner.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    (owner_ok && h7_manifest::valid_local_code(name)).then_some(code)
}

/// An `H7Error` value, `{code, message, vars?}`, as Lua sees it.
fn error_value(
    lua: &mlua::Lua,
    code: &str,
    message: &str,
    vars: Option<mlua::Value>,
) -> mlua::Result<mlua::Value> {
    let error = lua.create_table()?;
    error.set("code", code)?;
    error.set("message", message)?;
    if let Some(vars) = vars {
        error.set("vars", vars)?;
    }
    Ok(mlua::Value::Table(error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leading_code_is_owner_slash_snake_case() {
        assert_eq!(leading_code("h7/cancelled: gone"), Some("h7/cancelled"));
        assert_eq!(leading_code("git-x/no_repo: x"), Some("git-x/no_repo"));
        assert_eq!(leading_code("Some/Thing: x"), None);
        assert_eq!(leading_code("a.luau:3: oops"), None);
        assert_eq!(leading_code("password=hunter2"), None);
    }

    #[test]
    fn the_fake_clock_moves_only_when_told() {
        let clock = FakeClock::at(1_000);
        assert_eq!(clock.now_ms(), 1_000);
        clock.advance(250);
        assert_eq!(clock.now_ms(), 1_250);
        assert!(SystemClock.now_ms() > 1_700_000_000_000);
    }
}
