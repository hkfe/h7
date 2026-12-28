//! Faults (spec 7.4 and 10.2), one [`FaultBook`] per plugin. The host
//! keeps it across the plugin's VMs, so it outlives a restart.
//!
//! - A fault stops the plugin; it never turns it off for good. The
//!   kernel's restart policy (`RestartPolicy::plugin()`: 30 s, 2 min,
//!   10 min, then park) owns the hold: the book only counts the stops
//!   ([`FaultBook::restarts`]) and words the notice ([`Stopped::render`],
//!   [`next_step`]). `/plugin reload` and `/plugin log` revive it.
//! - Errors and overruns: [`ERROR_LIMIT`] errors in [`ERROR_WINDOW`], or
//!   [`TIMEOUT_LIMIT`] overruns since the plugin started, stop it.
//! - Out-of-memory, or a panic of host code, kills the VM: it stops at
//!   once.
//! - Each stop gives one coded notice ([`FaultBook::take_unnoticed`]);
//!   single errors only reach the log. Between a stop and the next
//!   [`FaultBook::started`], late faults never count towards a stop, so
//!   one stop is counted once; they still reach the log and
//!   [`FaultBook::totals`]. The host calls [`FaultBook::started`] after
//!   every load that succeeds, a restart included.
//! - Problems (`Log:Problem`) are not kept here: the host's Log service
//!   keeps them, with the plugin's log. The host moves the lines this
//!   book writes there ([`FaultBook::take_new`]), so each plugin has one
//!   log.
//! - The log ring keeps what happened, never what an error said: an
//!   error's text can hold anything (a token, a password), so a line has
//!   the file and line and, when the error starts with one, its code
//!   (only the plugin's own or H7's, `<plugin>/...` or `h7/...`). The
//!   notice's cause is the one place an error's first line shows, as
//!   spec 10.2 asks.
//!
//! Fault times are passed in, so a test can move the clock; log lines are
//! stamped with the wall clock.

use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime};

use h7_errors::Code;

use crate::error::PLUGIN_ERROR;
use crate::fault::Fault;

/// Errors within [`ERROR_WINDOW`] that stop a plugin. An error exactly
/// [`ERROR_WINDOW`] old is outside it.
pub const ERROR_LIMIT: usize = 5;
pub const ERROR_WINDOW: Duration = Duration::from_secs(60);
/// Overruns since the plugin last started that stop it.
pub const TIMEOUT_LIMIT: u32 = 3;
/// Log lines kept per plugin.
pub const LOG_LINES: usize = 200;
/// Characters kept of a log line.
pub const LINE_CHARS: usize = 200;

/// What the host does after a fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// In the log; the plugin goes on.
    Logged,
    /// The plugin stops: the host records it and returns the fault to
    /// the kernel, which holds it; `PluginNotices` then raises the notice.
    Stop(Stopped),
    /// Nothing to do: the VM was already gone, or the plugin has stopped
    /// and not started again (the fault is logged, never counted towards
    /// a stop).
    Ignored,
}

/// Why a plugin stopped, as spec 10.2 shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    pub code: Code,
    pub message: String,
    pub cause: String,
}

impl Stopped {
    /// Spec 10.2's block; `next` comes from [`next_step`] and the
    /// kernel's hold.
    pub fn render(&self, plugin: &str, next: &str) -> String {
        format!(
            "{plugin} stopped: {}\n  cause:  {}\n  next:   {next}",
            self.code, self.cause
        )
    }
}

/// How a log line shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

/// One line of a plugin's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub at: SystemTime,
    pub level: Level,
    /// At most [`LINE_CHARS`] characters.
    pub text: String,
}

/// One plugin's faults, stops and log.
#[derive(Debug, Clone)]
pub struct FaultBook {
    name: String,
    errors: VecDeque<Instant>,
    timeouts: u32,
    /// Stops since the last revive.
    restarts: u32,
    /// The last stop, until `PluginNotices` takes it.
    unnoticed: Option<Stopped>,
    /// The last stop, until a revive: what `plugins.list` shows.
    last: Option<Stopped>,
    /// Stopped and not started again: [`FaultBook::record`] logs faults
    /// but never counts them, so a late one does not count the same stop
    /// twice.
    halted: bool,
    log: VecDeque<LogLine>,
    /// The last lines of [`Self::log`] that [`FaultBook::take_new`] has
    /// not taken yet.
    unread: usize,
    /// Errors and timeouts since the book was made.
    totals: (u64, u64),
}

impl FaultBook {
    /// An empty book for the plugin `name`.
    pub fn new(name: &str) -> FaultBook {
        FaultBook {
            name: name.to_string(),
            errors: VecDeque::new(),
            timeouts: 0,
            restarts: 0,
            unnoticed: None,
            last: None,
            halted: false,
            log: VecDeque::new(),
            unread: 0,
            totals: (0, 0),
        }
    }

    /// The plugin's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The stops since the last revive.
    pub fn restarts(&self) -> u32 {
        self.restarts
    }

    /// The last stop, once: `PluginNotices` raises it.
    pub fn take_unnoticed(&mut self) -> Option<Stopped> {
        self.unnoticed.take()
    }

    /// The last stop since the last revive, kept after
    /// [`FaultBook::take_unnoticed`]: what `plugins.list` shows.
    pub fn last_stop(&self) -> Option<Stopped> {
        self.last.clone()
    }

    /// Stopped and not started again (a revive does not start it).
    pub fn halted(&self) -> bool {
        self.halted
    }

    /// The errors and the timeouts recorded since the book was made, a
    /// restart included: what `Plugins:Costs` reports.
    pub fn totals(&self) -> (u64, u64) {
        self.totals
    }

    /// Records `fault` at `now`.
    pub fn record(&mut self, fault: &Fault, now: Instant) -> Verdict {
        if self.halted {
            self.late(fault);
            return Verdict::Ignored;
        }
        match fault {
            Fault::Dead => Verdict::Ignored,
            Fault::CallError(text) | Fault::Handled(text) => {
                self.write(Level::Warn, &soft_line(&self.name, fault, text));
                Verdict::Logged
            }
            Fault::Error(text) => {
                self.write(Level::Error, &error_line(&self.name, text));
                self.totals.0 += 1;
                self.errors.push_back(now);
                while (self.errors.front())
                    .is_some_and(|&at| now.duration_since(at) >= ERROR_WINDOW)
                {
                    self.errors.pop_front();
                }
                if self.errors.len() < ERROR_LIMIT {
                    return Verdict::Logged;
                }
                let message = format!(
                    "{} stopped after {ERROR_LIMIT} errors in a minute",
                    self.name
                );
                Verdict::Stop(self.stop(message, cause_of(text)))
            }
            Fault::Timeout { budget, file } => {
                self.write(Level::Error, &timeout_line(*budget, file.as_deref()));
                self.totals.1 += 1;
                self.timeouts += 1;
                if self.timeouts < TIMEOUT_LIMIT {
                    return Verdict::Logged;
                }
                let message = format!("{} stopped after {TIMEOUT_LIMIT} overruns", self.name);
                Verdict::Stop(self.stop(message, fault.to_string()))
            }
            Fault::OutOfMemory => {
                self.write(Level::Error, "out of memory");
                let message = format!("{} ran out of memory", self.name);
                Verdict::Stop(self.stop(message, fault.to_string()))
            }
            Fault::Panic(_) => {
                // A panic's text is H7's, but may quote the plugin's data:
                // the log keeps none of it.
                self.write(Level::Error, "crash: H7 failed inside the plugin");
                let message = format!("{} stopped: H7 failed inside it", self.name);
                Verdict::Stop(self.stop(message, fault.to_string()))
            }
        }
    }

    /// A fault after a stop, before [`FaultBook::started`]: logged, and
    /// errors and overruns kept in [`FaultBook::totals`], but never
    /// counted towards a stop. Out-of-memory and panics after a stop are
    /// the same dying VM: nothing to add.
    fn late(&mut self, fault: &Fault) {
        match fault {
            Fault::CallError(text) | Fault::Handled(text) => {
                self.write(Level::Warn, &soft_line(&self.name, fault, text));
            }
            Fault::Error(text) => {
                self.write(Level::Error, &error_line(&self.name, text));
                self.totals.0 += 1;
            }
            Fault::Timeout { budget, file } => {
                self.write(Level::Error, &timeout_line(*budget, file.as_deref()));
                self.totals.1 += 1;
            }
            Fault::Dead | Fault::OutOfMemory | Fault::Panic(_) => {}
        }
    }

    /// A load that failed with `error`: it always stops the plugin.
    /// `now` is kept for symmetry with [`FaultBook::record`].
    pub fn load_failed(&mut self, error: &str, _now: Instant) -> Stopped {
        let line = error_line(&self.name, error);
        self.write(Level::Error, &format!("load {line}"));
        let message = format!("{} failed to load", self.name);
        self.stop(message, cause_of(error))
    }

    /// A stop the host decided (an unknown service...): counted and kept
    /// with its own code. The log line keeps the code and the message,
    /// not the cause.
    pub fn stopped(&mut self, s: Stopped) -> Stopped {
        self.write(Level::Error, &format!("{}: {}", s.code, s.message));
        self.keep(s)
    }

    /// The plugin started: the error and overrun counters start again.
    pub fn started(&mut self) {
        self.errors.clear();
        self.timeouts = 0;
        self.halted = false;
        self.write(Level::Info, "started");
    }

    /// `/plugin reload` or `/plugin log`: the stops count from 0 again.
    pub fn revived(&mut self) {
        self.restarts = 0;
        self.last = None;
        self.write(Level::Info, "revived");
    }

    fn stop(&mut self, message: String, cause: String) -> Stopped {
        self.keep(Stopped {
            code: PLUGIN_ERROR,
            message,
            cause,
        })
    }

    fn keep(&mut self, s: Stopped) -> Stopped {
        self.restarts = self.restarts.saturating_add(1);
        self.halted = true;
        self.write(Level::Error, &s.message);
        self.unnoticed = Some(s.clone());
        self.last = Some(s.clone());
        s
    }

    /// Keeps `text` in the log at `level`, cut to [`LINE_CHARS`] and
    /// stamped with the wall clock.
    pub fn write(&mut self, level: Level, text: &str) {
        if self.log.len() >= LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(LogLine {
            at: SystemTime::now(),
            level,
            text: text.chars().take(LINE_CHARS).collect(),
        });
        self.unread = (self.unread + 1).min(self.log.len());
    }

    /// The lines written since the last call, oldest first: the host
    /// moves them to the plugin's log.
    pub fn take_new(&mut self) -> Vec<LogLine> {
        let unread = std::mem::take(&mut self.unread);
        let skip = self.log.len().saturating_sub(unread);
        self.log.iter().skip(skip).cloned().collect()
    }

    /// The last [`LOG_LINES`] lines, oldest first.
    pub fn log(&self) -> &VecDeque<LogLine> {
        &self.log
    }
}

/// Spec 10.2's next step for a stop, from the hold the kernel applied:
/// `Some(d)` = "it restarts in <d rounded up>, or /plugin reload <p> ·
/// /plugin log <p>"; `None` (parked) = "it stays stopped until /plugin
/// reload <p> · /plugin log <p>".
pub fn next_step(plugin: &str, hold: Option<Duration>) -> String {
    match hold {
        Some(d) => format!(
            "it restarts in {}, or /plugin reload {plugin} · /plugin log {plugin}",
            human(d)
        ),
        None => format!("it stays stopped until /plugin reload {plugin} · /plugin log {plugin}"),
    }
}

/// "30 s", "2 min", "10 min": the hold left, rounded up to the second
/// (the kernel reports a little under the full hold).
fn human(d: Duration) -> String {
    let s = d.as_secs() + u64::from(d.subsec_nanos() > 0);
    if s >= 60 && s.is_multiple_of(60) {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

/// The log line of a handled or call error: `handled error: ...` or
/// `call error: ...`.
fn soft_line(plugin: &str, fault: &Fault, text: &str) -> String {
    let kind = match fault {
        Fault::CallError(_) => "call",
        _ => "handled",
    };
    format!("{kind} {}", error_line(plugin, text))
}

/// The log line of an overrun: the file only when it is a plugin file.
fn timeout_line(budget: Duration, file: Option<&str>) -> String {
    let ms = budget.as_millis();
    match file {
        Some(file) if is_file(file) => format!("timeout: {file} ({ms} ms)"),
        _ => format!("timeout ({ms} ms)"),
    }
}

/// The cause line: the error's first line, without mlua's kind, with its
/// `file:line` first and the colon after it dropped (spec 10.2:
/// `src/profile.luau:38 floor() got nil (Costs.Calls missing)`), cut to
/// [`LINE_CHARS`]. An empty error gives `no message`, so the notice never
/// shows an empty cause.
pub fn cause_of(error: &str) -> String {
    let first = error.lines().next().unwrap_or_default();
    let first = (KINDS.iter())
        .find_map(|kind| first.strip_prefix(kind))
        .unwrap_or(first);
    let text = match place(first) {
        Some((place, rest)) => format!("{place} {rest}"),
        None => first.to_string(),
    };
    if text.trim().is_empty() {
        return "no message".into();
    }
    text.chars().take(LINE_CHARS).collect()
}

/// The log line for an error of the plugin `plugin`: its file and line
/// and, when the message starts with one, its code (`git/no_repo`), never
/// its text. A code counts only when its owner is `plugin` or `h7`, so
/// data shaped like a code (`acme/private_repo`) stays out. Luau's
/// messages look like `git/init.luau:12: text`, after mlua's kind
/// (`runtime error: `).
pub fn error_line(plugin: &str, error: &str) -> String {
    let first = error.lines().next().unwrap_or_default();
    let first = (KINDS.iter())
        .find_map(|kind| first.strip_prefix(kind))
        .unwrap_or(first);
    let (place, rest) = match place(first) {
        Some((place, rest)) => (Some(place), rest),
        None => (None, first),
    };
    let code = (rest.split(':').next())
        .map(str::trim)
        .filter(|c| is_code(plugin, c));
    match (place, code) {
        (Some(place), Some(code)) => format!("error: {place} ({code})"),
        (Some(place), None) => format!("error: {place}"),
        (None, Some(code)) => format!("error ({code})"),
        (None, None) => "error".into(),
    }
}

/// The kinds mlua puts before a Lua error's message.
const KINDS: [&str; 2] = ["runtime error: ", "syntax error: "];

/// `file:line` at the start of `text`, and what follows it.
fn place(text: &str) -> Option<(String, &str)> {
    let (file, rest) = match text.strip_prefix("[string \"") {
        Some(named) => named.split_once("\"]:")?,
        None => text.split_once(':')?,
    };
    let (line, rest) = rest.split_once(':')?;
    let ok = is_file(file) && !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| (format!("{file}:{line}"), rest.trim_start()))
}

/// A plugin file name: `.luau` or `.lua`, path characters only.
fn is_file(file: &str) -> bool {
    (file.ends_with(".luau") || file.ends_with(".lua"))
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
}

/// An error code of `plugin` or H7: `<plugin>/<name>` or `h7/<name>`,
/// lower case.
fn is_code(plugin: &str, code: &str) -> bool {
    code.split_once('/').is_some_and(|(owner, name)| {
        (owner == plugin || owner == "h7")
            && !name.is_empty()
            && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}
