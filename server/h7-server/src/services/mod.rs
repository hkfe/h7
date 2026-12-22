//! The v2 service hosts (design spec 5): what `h7:GetService` hands a
//! plugin, one module per service.
//!
//! The host traits come from h7-api (M1.4). Until that crate lands here,
//! [`api`] holds the same traits as a stand-in. Nothing calls the hosts
//! yet: the per-plugin VM runtime (M3.1) wires them up.

// Wired up by M3.1; until then only the tests use these.
#![cfg_attr(not(test), allow(dead_code))]

pub mod api;
pub mod chat;
pub mod history;
pub mod log;
pub mod plugins;
pub mod presence;
pub mod sessions;
pub mod settings;
pub mod storage;
pub mod tasks;
pub mod value;
pub mod windows;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

/// What a thread or folder target means, for Settings' `For` and
/// Storage's folder and thread stores. A target is a `Session` (until
/// Sessions lands, M4.5, any table the implementation reads) or a string.
pub trait Targets: Send + Sync {
    /// The chat a thread target stands for, aliases resolved to the
    /// chat's current id: a Session, or a chat id.
    fn chat(&self, lua: &mlua::Lua, target: &mlua::Value) -> Option<String>;

    /// The folder a Session works in.
    fn folder(&self, lua: &mlua::Lua, target: &mlua::Value) -> Option<PathBuf>;

    /// Workspace's `Key` of a folder: the same folder always gives the
    /// same key, however it is written.
    fn folder_key(&self, folder: &Path) -> String;

    /// Whether `folder` is in `$workspace` (Git.d.luau's home and
    /// network-path rules).
    fn in_workspace(&self, folder: &Path) -> bool;
}

/// What Tasks and Log read the time from, so a test (and later
/// `H7Test.Clock`) can move time by hand.
pub trait Clock: Send + Sync {
    /// Server time in Unix milliseconds: `Tasks:Now`, log stamps.
    fn now_ms(&self) -> u64;
    /// Milliseconds on a clock that only moves forward, from an arbitrary
    /// start: timers and wall caps. Setting the system clock does not
    /// move it.
    fn mono_ms(&self) -> u64;
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        now.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    fn mono_ms(&self) -> u64 {
        static START: OnceLock<Instant> = OnceLock::new();
        let elapsed = START.get_or_init(Instant::now).elapsed();
        u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
    }
}

/// A clock that moves only when told to. [`FakeClock::advance`] moves
/// both readings; [`FakeClock::set_wall`] moves only the wall clock, as
/// when someone sets the system time.
#[derive(Clone, Default)]
pub struct FakeClock {
    mono: Arc<AtomicU64>,
    wall: Arc<AtomicU64>,
}

impl FakeClock {
    /// Both readings at `ms`.
    pub fn at(ms: u64) -> Self {
        Self {
            mono: Arc::new(AtomicU64::new(ms)),
            wall: Arc::new(AtomicU64::new(ms)),
        }
    }

    pub fn advance(&self, ms: u64) {
        self.mono.fetch_add(ms, Ordering::SeqCst);
        self.wall.fetch_add(ms, Ordering::SeqCst);
    }

    pub fn set_wall(&self, ms: u64) {
        self.wall.store(ms, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.wall.load(Ordering::SeqCst)
    }

    fn mono_ms(&self) -> u64 {
        self.mono.load(Ordering::SeqCst)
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

/// Targets for tests: a Session is a table with `ChatId` and `Folder`;
/// a chat id in `aliases` stands for another; folders under `/work` are
/// in the workspace, and a folder's key ignores case and slashes.
#[cfg(test)]
#[derive(Default)]
pub struct FakeTargets {
    pub aliases: std::collections::BTreeMap<String, String>,
}

#[cfg(test)]
impl Targets for FakeTargets {
    fn chat(&self, _lua: &mlua::Lua, target: &mlua::Value) -> Option<String> {
        let id = match target {
            mlua::Value::String(s) => s.to_str().ok()?.to_string(),
            mlua::Value::Table(t) => t.get::<String>("ChatId").ok()?,
            _ => return None,
        };
        Some(self.aliases.get(&id).cloned().unwrap_or(id))
    }

    fn folder(&self, _lua: &mlua::Lua, target: &mlua::Value) -> Option<PathBuf> {
        let mlua::Value::Table(t) = target else {
            return None;
        };
        t.get::<String>("Folder").ok().map(PathBuf::from)
    }

    fn folder_key(&self, folder: &Path) -> String {
        let text = folder.to_string_lossy().replace('\\', "/").to_lowercase();
        text.trim_end_matches('/').to_string()
    }

    fn in_workspace(&self, folder: &Path) -> bool {
        self.folder_key(folder).starts_with("/work")
    }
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
        assert_eq!(clock.mono_ms(), 1_250);
        clock.set_wall(9_000);
        assert_eq!((clock.now_ms(), clock.mono_ms()), (9_000, 1_250));
        assert!(SystemClock.now_ms() > 1_700_000_000_000);
        let mono = SystemClock.mono_ms();
        assert!(SystemClock.mono_ms() >= mono);
    }
}
