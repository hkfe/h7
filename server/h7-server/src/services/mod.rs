//! The v2 service hosts (design spec 5): what `h7:GetService` hands a
//! plugin, one module per service.
//!
//! Each file is one service's host: what H7 does behind its methods, with
//! its scope and parameter checks. So far [`tasks`], [`log`], [`prompt`]
//! and [`tools`]; [`settings`], [`storage`], [`sessions`], [`windows`],
//! [`chat`] and [`history`]; [`plugins`] and [`presence`]; the capability
//! set of task M4.3: [`net`], [`exec`], [`fs`] and [`secrets`]; of M4.4:
//! [`theme`], [`notify`] and [`clipboard`]; the power set's [`agents`] and
//! [`approvals`] of M4.7; M4.8's [`model`] and [`backends`]; and M4.9's
//! [`workspace`] and [`git`] (over the per-repository watcher in
//! [`crate::git`]).
//!
//! Every capability method takes the calling plugin's [`Caller`] and its
//! declared parameters, and returns `Err(H7Error)` for a failure. The Luau
//! glue decides how a failure shows: `h7/scope_denied` and
//! `h7/bad_argument` are thrown, the rest are error values.
//!
//! Stand-ins until their tasks land: the host traits come from h7-api
//! (M1.4), and until that crate lands here [`api`] holds the same traits;
//! [`Caller`] holds what h7-api's `Grant` will, and [`Thread`] what the
//! hub knows of each open thread, its folder and its environment (R6).
//! The v2 runtime ([`crate::plugins_v2`]) wires [`log`] and [`tasks`],
//! whose tables apigen generates; the rest wait for their generated
//! tables, and the capability hosts for the install consent record.

// Only Log and Tasks are wired so far (see above); the tests use the rest.
#![allow(dead_code)]

pub mod agents;
pub mod api;
pub mod approvals;
pub mod backends;
pub mod chat;
pub mod clipboard;
pub mod exec;
pub mod fs;
pub mod git;
pub mod history;
pub mod log;
pub mod model;
pub mod net;
pub mod notify;
pub mod plugins;
pub mod presence;
pub mod prompt;
pub mod secrets;
pub mod sessions;
pub mod settings;
pub mod storage;
pub mod tasks;
pub mod theme;
pub mod tools;
pub mod value;
pub mod windows;
pub mod workspace;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use h7_lua::error::H7Error;
use h7_lua::{Origin, PluginId};

/// A method needs a scope or parameter the manifest did not declare.
pub const SCOPE_DENIED: &str = "h7/scope_denied";
/// A wrong argument.
pub const BAD_ARGUMENT: &str = "h7/bad_argument";
/// Too many calls at once.
pub const TOO_MANY: &str = "h7/too_many";
/// The service cannot work here.
pub const UNAVAILABLE: &str = "h7/unavailable";

/// The plugin calling a method.
#[derive(Debug, Clone)]
pub struct Caller {
    /// Its name: `discord`.
    pub plugin: String,
    /// Where it comes from. Two plugins of one name from different places
    /// share no data folder and no rate limit.
    pub origin: Origin,
    /// The folder of the thread the call is for, if any.
    pub thread: Option<PathBuf>,
}

impl Caller {
    /// One of the user's plugins.
    pub fn new(plugin: impl Into<String>) -> Caller {
        Caller {
            plugin: plugin.into(),
            origin: Origin::Home,
            thread: None,
        }
    }

    pub fn id(&self) -> PluginId {
        PluginId {
            name: self.plugin.clone(),
            origin: self.origin.clone(),
        }
    }

    /// A project folder's plugin: it gets no secrets.
    pub fn folder_view(&self) -> bool {
        matches!(self.origin, Origin::Folder(_))
    }
}

/// One open thread, as the services see it.
#[derive(Debug, Clone, Default)]
pub struct Thread {
    /// Its session id: what a Session handle names.
    pub session: String,
    pub folder: PathBuf,
    /// The variables it keeps from the shell that opened it (R6).
    pub env: Vec<(String, String)>,
}

/// Every open thread, asked at each call.
pub type Threads = Arc<dyn Fn() -> Vec<Thread> + Send + Sync>;

/// An error value with a v2 code.
pub fn error(code: &str, message: impl Into<String>) -> H7Error {
    H7Error {
        code: code.to_string(),
        message: message.into(),
        retry: None,
        after_ms: None,
        details: None,
    }
}

/// Whether a plugin that declared `declared` of a service holds `scope`:
/// itself, or through `implies`, that service's `(scope, implied)` pairs
/// from its `service.toml`.
pub fn holds(declared: &[&str], scope: &str, implies: &[(&str, &str)]) -> bool {
    let mut held: Vec<&str> = declared.to_vec();
    let mut i = 0;
    while let Some(&s) = held.get(i) {
        for (from, to) in implies {
            if *from == s && !held.contains(to) {
                held.push(to);
            }
        }
        i += 1;
    }
    held.contains(&scope)
}

/// An `h7/scope_denied` unless `declared` holds `scope` (see [`holds`]).
pub fn need_scope(
    caller: &Caller,
    service: &str,
    declared: &[&str],
    scope: &str,
    implies: &[(&str, &str)],
    method: &str,
) -> Result<(), H7Error> {
    if holds(declared, scope, implies) {
        return Ok(());
    }
    Err(error(
        SCOPE_DENIED,
        format!(
            "{} may not call {method}: add {scope} to [services] {service} in plugin.toml",
            caller.plugin
        ),
    ))
}

/// An `h7/bad_argument`.
pub fn bad_argument(message: impl Into<String>) -> H7Error {
    error(BAD_ARGUMENT, message)
}

/// A time limit in milliseconds as Luau gives it: the default when
/// absent, at most `max`; a value that is not a positive number is wrong.
pub fn time_limit(
    ms: Option<f64>,
    default: std::time::Duration,
    max: std::time::Duration,
) -> Result<std::time::Duration, H7Error> {
    let Some(ms) = ms else {
        return Ok(default);
    };
    if !ms.is_finite() || ms <= 0.0 {
        return Err(bad_argument(format!(
            "TimeoutMs is a number of milliseconds above 0, not {ms}"
        )));
    }
    // Clamped before the conversion: `from_secs_f64` panics on a huge value.
    Ok(std::time::Duration::from_secs_f64(
        (ms / 1000.0).min(max.as_secs_f64()),
    ))
}

/// What a thread or folder target means, for Settings' `For` and
/// Storage's folder and thread stores. A target is a `Session` (until
/// Sessions lands, M4.5, any table the implementation reads) or a string.
pub trait Targets: Send + Sync {
    /// The chat a thread target stands for, aliases resolved to the
    /// chat's current id: a Session, or a chat id.
    fn chat(&self, lua: &mlua::Lua, target: &mlua::Value) -> Option<String>;

    /// Whether `target` is a thread that has no chat yet (its agent has
    /// not started), where [`Targets::chat`] gives none.
    fn chat_pending(&self, _lua: &mlua::Lua, _target: &mlua::Value) -> bool {
        false
    }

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

/// The real clock. Its time is the core's (`h7_core::testkit::now`): a
/// testkit build with `H7_TEST_CLOCK` set gives plugins the same fixed
/// time the core stamps events with, so `Tasks:Now` and an agent's
/// `StartedAtMs` agree.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        let now = h7_core::testkit::now().duration_since(std::time::UNIX_EPOCH);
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

    /// A Session table with an `Id` and no `ChatId`.
    fn chat_pending(&self, _lua: &mlua::Lua, target: &mlua::Value) -> bool {
        let mlua::Value::Table(t) = target else {
            return false;
        };
        t.get::<Option<String>>("ChatId").ok().flatten().is_none()
            && t.get::<Option<String>>("Id").ok().flatten().is_some()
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
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;

    #[test]
    fn a_scope_holds_itself_and_what_it_implies() {
        let implies = [("bypass", "drive"), ("drive", "read")];
        assert!(holds(&["bypass"], "read", &implies));
        assert!(holds(&["drive"], "drive", &implies));
        assert!(!holds(&["drive"], "bypass", &implies));
        assert!(!holds(&[], "read", &implies));
        let err = need_scope(&Caller::new("p"), "x", &["read"], "drive", &implies, "X:Y");
        let err = err.unwrap_err();
        assert_eq!(err.code, SCOPE_DENIED);
        assert!(
            err.message.contains("add drive to [services] x"),
            "{}",
            err.message
        );
    }

    #[test]
    fn time_limit_clamps_huge_values_without_panicking() {
        let (default, max) = (Duration::from_secs(30), Duration::from_secs(600));
        for ms in [1e300, f64::MAX, 1e19 * 1000.0] {
            assert_eq!(time_limit(Some(ms), default, max).unwrap(), max, "{ms}");
        }
        assert_eq!(time_limit(None, default, max).unwrap(), default);
        assert_eq!(
            time_limit(Some(1500.0), default, max).unwrap(),
            Duration::from_millis(1500)
        );
        for ms in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(time_limit(Some(ms), default, max).is_err(), "{ms}");
        }
    }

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
