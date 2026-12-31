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
//! - The log ring and the stop's cause keep the error's text, redacted
//!   first: an error can hold anything (a token, a password, a home
//!   path), so it goes through the same scrubber as `Secrets:Redact` and
//!   `h7 bug` ([`crate::scrub::redact`]), after the host hid every known
//!   vault value as `[secret]` ([`Fault::hidden`]), as it does for the
//!   plugin's own lines. The host redacts before it takes the books'
//!   lock ([`Fault::redacted`]), as the scrubber runs Luau: the book gets
//!   text that is already redacted. An error line keeps its message and
//!   Luau traceback, up to [`ERROR_CHARS`] characters; other
//!   lines keep [`LINE_CHARS`]. Control characters become spaces, so a
//!   line never moves a terminal's cursor.
//! - A call the Warden refused is one line per tool and code, with the
//!   fix ([`FaultBook::refused`]); repeats are only counted, with the
//!   first and last time. The rows belong to one plugin version
//!   ([`FaultBook::refusals_of`]); the host writes them to the plugin's
//!   node and raises one notice per row ([`FaultBook::take_refusals`]).
//!
//! Fault times are passed in, so a test can move the clock; log lines are
//! stamped with the wall clock.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant, SystemTime};

use h7_errors::Code;

use crate::error::PLUGIN_ERROR;
use crate::fault::Fault;
use crate::scrub::REDACT_BYTES;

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
/// Characters kept of an error's log line: all the scrubber read.
pub const ERROR_CHARS: usize = REDACT_BYTES;
/// Refused (tool, code) pairs kept per plugin. Past it, a new pair is
/// only counted, apart, and never logged.
pub const REFUSALS_KEPT: usize = 64;
/// How long server.log waits before it hears again of a refused pair
/// whose count grew.
pub const REFUSAL_SUMMARY_MS: u64 = 5 * 60 * 1000;

/// The calls the Warden refused a plugin for one tool and code, since
/// its last revive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub tool: String,
    pub code: String,
    /// What the author changes in plugin.toml so the call is let through.
    pub fix: String,
    pub count: u64,
    /// Wall-clock milliseconds of the first and the last refusal.
    pub first_ms: u64,
    pub last_ms: u64,
}

/// What one refusal asks of the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The first of its pair: server.log gets it in full.
    First,
    /// The count grew and the last summary is [`REFUSAL_SUMMARY_MS`] old:
    /// server.log gets one line with the count.
    Summary(u64),
    /// Only counted.
    Counted,
}

/// What the host writes after refusals: every row, for the plugin's
/// node, and the rows not yet raised as a notice since the last start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusalsDue {
    pub rows: Vec<Refusal>,
    pub notice: Vec<Refusal>,
}

/// One refused pair and what the host has said of it.
#[derive(Debug, Clone)]
struct Kept {
    row: Refusal,
    /// Raised as a notice since the last start.
    noticed: bool,
    /// When server.log last heard of it.
    summary_ms: u64,
}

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
    /// At most [`LINE_CHARS`] characters, [`ERROR_CHARS`] for an error,
    /// [`crate::log::LINE_BYTES`] bytes for a line the plugin wrote.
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
    /// Calls the Warden refused since the last revive, by (tool, code).
    refusals: BTreeMap<(String, String), Kept>,
    /// Refusals of pairs past [`REFUSALS_KEPT`].
    refusals_over: u64,
    /// The plugin version the refusals are of.
    refusals_version: String,
    /// The rows changed since [`FaultBook::take_refusals`] last took them.
    refusals_changed: bool,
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
            refusals: BTreeMap::new(),
            refusals_over: 0,
            refusals_version: String::new(),
            refusals_changed: false,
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

    /// Records `fault` at `now`. Its text must be redacted already
    /// ([`Fault::redacted`]).
    pub fn record(&mut self, fault: &Fault, now: Instant) -> Verdict {
        if self.halted {
            self.late(fault);
            return Verdict::Ignored;
        }
        match fault {
            Fault::Dead => Verdict::Ignored,
            Fault::CallError(text) | Fault::Handled(text) => {
                self.write_error(Level::Warn, &soft_line(fault, text));
                Verdict::Logged
            }
            Fault::Error(text) => {
                self.write_error(Level::Error, &error_line(text));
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
                self.write_error(Level::Warn, &soft_line(fault, text));
            }
            Fault::Error(text) => {
                self.write_error(Level::Error, &error_line(text));
                self.totals.0 += 1;
            }
            Fault::Timeout { budget, file } => {
                self.write(Level::Error, &timeout_line(*budget, file.as_deref()));
                self.totals.1 += 1;
            }
            Fault::Dead | Fault::OutOfMemory | Fault::Panic(_) => {}
        }
    }

    /// A load that failed with `error`, redacted already: it always
    /// stops the plugin. `now` is kept for symmetry with
    /// [`FaultBook::record`].
    pub fn load_failed(&mut self, error: &str, _now: Instant) -> Stopped {
        let line = error_line(error);
        self.write_error(Level::Error, &format!("load {line}"));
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
    /// A start clears the plugin's notices and node, so the refusals are
    /// written and raised again.
    pub fn started(&mut self) {
        self.errors.clear();
        self.timeouts = 0;
        self.halted = false;
        for k in self.refusals.values_mut() {
            k.noticed = false;
        }
        self.refusals_changed = !self.refusals.is_empty();
        self.write(Level::Info, "started");
    }

    /// `/plugin reload` or `/plugin log`: the stops count from 0 again,
    /// and a refusal is logged again the next time it happens.
    pub fn revived(&mut self) {
        self.restarts = 0;
        self.last = None;
        self.clear_refusals();
        self.write(Level::Info, "revived");
    }

    fn clear_refusals(&mut self) {
        self.refusals_changed |= !self.refusals.is_empty();
        self.refusals.clear();
        self.refusals_over = 0;
    }

    /// The plugin's version, at each load: another version's refusals
    /// are another plugin's, so they start over.
    pub fn refusals_of(&mut self, version: &str) {
        if self.refusals_version != version {
            self.clear_refusals();
            self.refusals_version = version.to_string();
        }
    }

    /// The Warden refused a call of the plugin's at `now_ms`: `tool`
    /// (`git:read`) with `code` (`h7/tool_not_granted`). The first time
    /// for a tool and code since the last revive, the log gets one line
    /// with `fix`; after that it is only counted.
    pub fn refused(&mut self, tool: &str, code: &str, fix: &str, now_ms: u64) -> Refused {
        let key = (tool.to_string(), code.to_string());
        if let Some(k) = self.refusals.get_mut(&key) {
            let r = &mut k.row;
            r.count += 1;
            r.last_ms = r.last_ms.max(now_ms);
            if now_ms.saturating_sub(k.summary_ms) < REFUSAL_SUMMARY_MS {
                return Refused::Counted;
            }
            k.summary_ms = now_ms;
            self.refusals_changed = true;
            return Refused::Summary(r.count);
        }
        if self.refusals.len() >= REFUSALS_KEPT {
            self.refusals_over += 1;
            return Refused::Counted;
        }
        let row = Refusal {
            tool: tool.to_string(),
            code: code.to_string(),
            fix: fix.to_string(),
            count: 1,
            first_ms: now_ms,
            last_ms: now_ms,
        };
        self.refusals.insert(
            key,
            Kept {
                row,
                noticed: false,
                summary_ms: now_ms,
            },
        );
        self.refusals_changed = true;
        self.write(Level::Error, &format!("refused {tool} ({code}): {fix}"));
        Refused::First
    }

    /// The calls refused since the last revive, a row for each pair kept,
    /// and the times for pairs past [`REFUSALS_KEPT`].
    pub fn refusals(&self) -> (Vec<Refusal>, u64) {
        let kept = (self.refusals.values()).map(|k| k.row.clone()).collect();
        (kept, self.refusals_over)
    }

    /// What changed since the last call: every row, and the rows to raise
    /// a notice for (each once per start). None when nothing changed.
    pub fn take_refusals(&mut self) -> Option<RefusalsDue> {
        if !std::mem::take(&mut self.refusals_changed) {
            return None;
        }
        let mut notice = Vec::new();
        for k in self.refusals.values_mut() {
            if !k.noticed {
                k.noticed = true;
                notice.push(k.row.clone());
            }
        }
        Some(RefusalsDue {
            rows: self.refusals().0,
            notice,
        })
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
    /// stamped with the wall clock. Control characters (a newline, an
    /// escape) become spaces.
    pub fn write(&mut self, level: Level, text: &str) {
        self.push(level, text, LINE_CHARS);
    }

    /// [`FaultBook::write`] for a line the plugin wrote (`print`, `warn`,
    /// `Log`): cut to [`crate::log::LINE_BYTES`] bytes, never inside a
    /// character. Its text must be redacted already.
    pub fn write_plugin(&mut self, level: Level, text: &str) {
        let text = crate::log::cut(text, crate::log::LINE_BYTES);
        self.push(level, text, usize::MAX);
    }

    /// [`FaultBook::write`] for an error's line, its traceback too: cut
    /// to [`ERROR_CHARS`]. Its text must be redacted already.
    pub fn write_error(&mut self, level: Level, text: &str) {
        self.push(level, text, ERROR_CHARS);
    }

    fn push(&mut self, level: Level, text: &str, max: usize) {
        if self.log.len() >= LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(LogLine {
            at: SystemTime::now(),
            level,
            text: (text.chars())
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(max)
                .collect(),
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
fn soft_line(fault: &Fault, text: &str) -> String {
    let kind = match fault {
        Fault::CallError(_) => "call",
        _ => "handled",
    };
    format!("{kind} {}", error_line(text))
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

/// The log line for an error: its text (redacted by the caller), with
/// mlua's kind (`runtime error: `) dropped and its `file:line` first, as
/// [`cause_of`] puts it: `error: src/a.luau:12 git/no_repo: not a repo`.
/// An empty error gives `error`.
pub fn error_line(error: &str) -> String {
    let text = (KINDS.iter())
        .find_map(|kind| error.strip_prefix(kind))
        .unwrap_or(error);
    let text = match place(text) {
        Some((place, rest)) => format!("{place} {rest}"),
        None => text.to_string(),
    };
    if text.trim().is_empty() {
        return "error".into();
    }
    format!("error: {}", text.trim_end())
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
