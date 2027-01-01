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
//!   Luau traceback, up to [`ERROR_CHARS`] characters, as does a
//!   problem's line and its fix and next; other lines keep
//!   [`LINE_CHARS`]. Control characters become spaces, so a
//!   line never moves a terminal's cursor.
//! - Problems are loud once (error codes spec 11.2): each once key
//!   ([`OnceKey`]: the code, its `once` fields and the plugin's version)
//!   reaches the log once, as spec 11.3's line and its details
//!   ([`FaultBook::problem`]). Repeats are only counted, with the first
//!   and last time, and the line shows the count (`(x3)`). A revive
//!   forgets every key; a new version needs no reset, as the version is
//!   in the key ([`FaultBook::refusals_of`] drops the old version's).
//! - A call the Warden refused is the problem `h7/plugin_refused`, one
//!   per tool ([`FaultBook::refused`]). The host writes the rows to the
//!   plugin's node and raises one notice per row
//!   ([`FaultBook::take_refusals`]), its id the once key's.
//!
//! Fault times are passed in, so a test can move the clock; log lines are
//! stamped with the wall clock.

use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime};

use h7_errors::once::{OnceBook, OnceKey, Seen};
use h7_errors::{Code, Severity, codes};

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
/// Once keys kept per plugin. Past it, a new key is only counted, apart,
/// and never logged.
pub const PROBLEMS_KEPT: usize = 64;

/// One problem as the plugin's log shows it (error codes spec 11.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: String,
    /// The log line's level.
    pub severity: Severity,
    /// The filled message.
    pub message: String,
    /// What the plugin's author changes; empty when there is nothing.
    pub fix: String,
    /// What the person can do now; empty when there is nothing.
    pub next: String,
}

/// The calls the Warden refused a plugin for one tool, since its last
/// revive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub tool: String,
    /// The Warden's code for the first refusal.
    pub code: String,
    /// What the author changes in plugin.toml so the call is let through.
    pub fix: String,
    pub count: u64,
    /// Wall-clock milliseconds of the first and the last refusal.
    pub first_ms: u64,
    pub last_ms: u64,
    /// The once key's id: the id of its notice.
    pub once: String,
}

/// What the host writes after refusals: every row, for the plugin's
/// node, and the rows not yet raised as a notice since the last start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusalsDue {
    pub rows: Vec<Refusal>,
    pub notice: Vec<Refusal>,
}

/// One once key's problem and what the host has said of it.
#[derive(Debug, Clone)]
struct Kept {
    problem: Problem,
    /// The refused tool and the Warden's code, for a refusal.
    refused: Option<(String, String)>,
    /// Raised as a notice since the last start.
    noticed: bool,
    /// Its first line, counted among every line ever written to the log.
    line: u64,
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
    /// The lines ever written to [`Self::log`].
    written: u64,
    /// The last lines of [`Self::log`] that [`FaultBook::take_new`] has
    /// not taken yet.
    unread: usize,
    /// Errors and timeouts since the book was made.
    totals: (u64, u64),
    /// The problems since the last revive, by once key.
    problems: OnceBook<Kept>,
    /// The plugin version loaded last: the version in its once keys.
    version: String,
    /// The refusal rows changed since [`FaultBook::take_refusals`] last
    /// took them.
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
            written: 0,
            unread: 0,
            totals: (0, 0),
            problems: OnceBook::new(PROBLEMS_KEPT),
            version: String::new(),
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
        for k in self.problems.values_mut() {
            k.noticed = false;
        }
        self.refusals_changed = self.has_refusals();
        self.write(Level::Info, "started");
    }

    /// `/plugin reload`, `/plugin log` or a consent change: the stops
    /// count from 0 again, and every problem is logged again the next
    /// time it happens (error codes spec 11.2).
    pub fn revived(&mut self) {
        self.restarts = 0;
        self.last = None;
        self.refusals_changed |= self.has_refusals();
        self.problems.clear();
        self.write(Level::Info, "revived");
    }

    fn has_refusals(&self) -> bool {
        (self.problems.iter()).any(|(_, _, k)| k.refused.is_some())
    }

    /// The plugin's version, at each load: the version in its once keys.
    /// Another version's problems are another plugin's, so its keys go.
    pub fn refusals_of(&mut self, version: &str) {
        if self.version != version {
            self.refusals_changed |= self.has_refusals();
            self.problems.retain(|k| k.version() == version);
            self.version = version.to_string();
        }
    }

    /// The once key of `code` raised by this plugin's version, with the
    /// values `field` gives for the fields its `once` names.
    pub fn key(
        &self,
        code: &str,
        once: &[&str],
        field: impl Fn(&str) -> Option<String>,
    ) -> OnceKey {
        OnceKey::new(code, once, field, &self.version)
    }

    /// A problem with `key` at `now_ms`. The first time since the last
    /// revive, the log gets spec 11.3's line for `problem()` and its
    /// details; after that it is only counted, and the line shows the
    /// count.
    pub fn problem(
        &mut self,
        key: &OnceKey,
        problem: impl FnOnce() -> Problem,
        now_ms: u64,
    ) -> Seen {
        self.note(key, now_ms, |line| Kept {
            problem: problem(),
            refused: None,
            noticed: false,
            line,
        })
    }

    fn note(&mut self, key: &OnceKey, now_ms: u64, kept: impl FnOnce(u64) -> Kept) -> Seen {
        let line = self.written;
        let seen = self.problems.record(key, now_ms, || kept(line));
        let Some((count, k)) = self.problems.get(key) else {
            return seen;
        };
        if seen == Seen::First {
            let p = k.problem.clone();
            let level = level_of(p.severity);
            self.push(level, &head(&p, 1), usize::MAX);
            if !p.fix.is_empty() {
                self.push(level, &format!("  fix:    {}", p.fix), ERROR_CHARS);
            }
            if !p.next.is_empty() {
                self.push(level, &format!("  next:   {}", p.next), ERROR_CHARS);
            }
            return seen;
        }
        // The first line shows the count, while it is still in the log.
        let first = self.written - self.log.len() as u64;
        if let Some(i) = k.line.checked_sub(first)
            && let Some(l) = usize::try_from(i).ok().and_then(|i| self.log.get_mut(i))
        {
            l.text = head(&k.problem, count.count);
        }
        seen
    }

    /// The Warden refused a call of the plugin's at `now_ms`: `tool`
    /// (`git:read`) with `code` (`h7/tool_not_granted`). It is the problem
    /// `h7/plugin_refused`, whose once key is the plugin and the tool:
    /// the first time since the last revive, the log gets its line with
    /// `fix`; after that it is only counted.
    pub fn refused(&mut self, tool: &str, code: &str, fix: &str, now_ms: u64) -> Seen {
        let refused = codes::PLUGIN_REFUSED;
        let spec = h7_errors::global().get(refused);
        let once = spec.map_or(&["plugin", "tool"] as &[&str], |s| s.once);
        let name = self.name.clone();
        let key = self.key(refused.as_str(), once, |f| match f {
            "plugin" => Some(name.clone()),
            "tool" => Some(tool.to_string()),
            _ => None,
        });
        let args = [("plugin", name.as_str()), ("tool", tool)];
        let seen = self.note(&key, now_ms, |line| Kept {
            problem: Problem {
                code: refused.as_str().to_string(),
                severity: spec.map_or(Severity::Warn, |s| s.severity),
                message: spec.map_or_else(
                    || format!("{name} was refused {tool}"),
                    |s| s.message_with(&args),
                ),
                fix: fix.to_string(),
                next: spec.map(|s| s.next_with(&args)).unwrap_or_default(),
            },
            refused: Some((tool.to_string(), code.to_string())),
            noticed: false,
            line,
        });
        if seen != Seen::Counted {
            self.refusals_changed = true;
        }
        seen
    }

    /// The calls refused since the last revive, a row for each tool kept,
    /// and the problems past [`PROBLEMS_KEPT`].
    pub fn refusals(&self) -> (Vec<Refusal>, u64) {
        let kept = (self.problems.iter())
            .filter_map(|(key, count, k)| {
                let (tool, code) = k.refused.as_ref()?;
                Some(Refusal {
                    tool: tool.clone(),
                    code: code.clone(),
                    fix: k.problem.fix.clone(),
                    count: count.count,
                    first_ms: count.first_ms,
                    last_ms: count.last_ms,
                    once: key.id(),
                })
            })
            .collect();
        (kept, self.problems.over())
    }

    /// What changed since the last call: every row, and the rows to raise
    /// a notice for (each once per start). None when nothing changed.
    pub fn take_refusals(&mut self) -> Option<RefusalsDue> {
        if !std::mem::take(&mut self.refusals_changed) {
            return None;
        }
        let mut due = Vec::new();
        for (key, _, k) in self.problems.iter_mut() {
            if k.refused.is_some() && !k.noticed {
                k.noticed = true;
                due.push(key.id());
            }
        }
        let rows = self.refusals().0;
        let notice = (rows.iter())
            .filter(|r| due.contains(&r.once))
            .cloned()
            .collect();
        Some(RefusalsDue { rows, notice })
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
            text: clean(text, max),
        });
        self.written += 1;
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

/// `text` with control characters (a newline, an escape) as spaces, cut
/// to `max` characters.
fn clean(text: &str, max: usize) -> String {
    (text.chars())
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect()
}

/// The log level of a problem's severity (error codes spec 6.3).
pub fn level_of(severity: Severity) -> Level {
    match severity {
        Severity::Info => Level::Info,
        Severity::Warn => Level::Warn,
        Severity::Error | Severity::Fatal => Level::Error,
    }
}

/// The first line of a problem in the plugin's log (error codes spec
/// 11.3): its code and message, cut to [`ERROR_CHARS`], then `(xN)` when
/// it happened more than once. The level is the line's own.
pub fn head(p: &Problem, count: u64) -> String {
    let text: String = clean(&format!("{} {}", p.code, p.message), ERROR_CHARS);
    if count > 1 {
        format!("{text} (x{count})")
    } else {
        text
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
