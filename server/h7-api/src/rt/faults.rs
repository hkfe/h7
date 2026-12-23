//! Faults and reporting (design spec 7.1 and 7.4), one [`FaultBook`] per
//! plugin. The host keeps it across the plugin's VMs, so it outlives a
//! reload.
//!
//! - Errors and overruns: [`ERROR_LIMIT`] errors in [`ERROR_WINDOW`], or
//!   [`TIMEOUT_LIMIT`] overruns, turn the plugin off until its files change
//!   or H7 restarts.
//! - Out-of-memory, or a panic of host code, kills the VM: the first time
//!   it is reloaded, and a second time within [`OOM_WINDOW`] turns the
//!   plugin off.
//! - Turning off gives one notice; single errors only reach the log.
//! - Problems (`Log:Problem`) show at most [`PROBLEMS_SHOWN`] in
//!   [`PROBLEMS_WINDOW`]; the rest are only kept.
//! - The log ring keeps what happened, never what an error said: an
//!   error's text can hold anything (a token, a password), so a line has
//!   the file and line and, when the error starts with one, its code
//!   (only the plugin's own or H7's, `<plugin>/...` or `h7/...`).
//!
//! Fault times are passed in, so a test can move the clock; log lines are
//! stamped with the wall clock.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use super::vm::Fault;

/// Errors within [`ERROR_WINDOW`] that turn a plugin off. An error
/// exactly [`ERROR_WINDOW`] old is outside it.
pub const ERROR_LIMIT: usize = 5;
pub const ERROR_WINDOW: Duration = Duration::from_secs(60);
/// Overruns since the plugin was last on that turn it off.
pub const TIMEOUT_LIMIT: u32 = 3;
/// A second out-of-memory or crash within this turns the plugin off.
pub const OOM_WINDOW: Duration = Duration::from_secs(600);
/// Problems shown per plugin in [`PROBLEMS_WINDOW`].
pub const PROBLEMS_SHOWN: usize = 5;
pub const PROBLEMS_WINDOW: Duration = Duration::from_secs(10);
/// Problems kept per plugin.
pub const PROBLEMS_KEPT: usize = 50;
/// Log lines kept per plugin.
pub const LOG_LINES: usize = 200;
/// Characters kept of a log line.
pub const LINE_CHARS: usize = 200;
/// Characters kept of a problem's message and of its help.
pub const PROBLEM_CHARS: usize = 500;

/// The files of a plugin and when they changed: a plugin that is off
/// loads again once these differ.
pub type Stamps = Vec<(PathBuf, Option<SystemTime>)>;

/// What the host does after a fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// It is in the log; the plugin goes on.
    Logged,
    /// The VM died: make it again.
    Reload,
    /// The plugin is off now: unmount it and show this notice.
    Off(String),
    /// Nothing to do: the VM was gone already, or the plugin is off.
    Ignored,
}

/// How a problem or a log line shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

/// A problem a plugin raised.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    /// `<plugin>/<code>`.
    pub code: String,
    pub level: Level,
    pub message: String,
    pub help: Option<String>,
    /// It was shown, not held back by the rate limit. Set by
    /// [`FaultBook::problem`].
    pub shown: bool,
    pub at: SystemTime,
}

impl Problem {
    /// How it shows: `<code>: <message>`, then its help.
    pub fn text(&self) -> String {
        match &self.help {
            Some(help) if !help.is_empty() => format!("{}: {} {help}", self.code, self.message),
            _ => format!("{}: {}", self.code, self.message),
        }
    }
}

/// One line of a plugin's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub at: SystemTime,
    pub level: Level,
    /// At most [`LINE_CHARS`] characters.
    pub text: String,
}

/// Why a plugin turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffReason {
    /// [`ERROR_LIMIT`] errors in [`ERROR_WINDOW`].
    Errors,
    /// [`TIMEOUT_LIMIT`] overruns.
    Timeouts,
    /// A second out-of-memory or crash within [`OOM_WINDOW`].
    Crashes,
}

impl OffReason {
    fn text(self) -> &'static str {
        match self {
            OffReason::Errors => "repeated errors",
            OffReason::Timeouts => "repeated timeouts",
            OffReason::Crashes => "crashing or running out of memory twice",
        }
    }
}

/// One plugin's faults, problems and log.
#[derive(Debug, Clone)]
pub struct FaultBook {
    name: String,
    errors: VecDeque<Instant>,
    timeouts: u32,
    /// When the VM last died of out-of-memory or a crash.
    crashed: Option<Instant>,
    /// Off, with its files as they were then.
    off: Option<Stamps>,
    problems: VecDeque<Problem>,
    shown: VecDeque<Instant>,
    log: VecDeque<LogLine>,
    /// Errors and timeouts since the book was made, off or not.
    totals: (u64, u64),
}

impl FaultBook {
    /// An empty book for the plugin `name`.
    pub fn new(name: &str) -> FaultBook {
        FaultBook {
            name: name.to_string(),
            errors: VecDeque::new(),
            timeouts: 0,
            crashed: None,
            off: None,
            problems: VecDeque::new(),
            shown: VecDeque::new(),
            log: VecDeque::new(),
            totals: (0, 0),
        }
    }

    /// The plugin's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The errors and the timeouts recorded since the book was made, a
    /// retry included: what `Plugins:Costs` reports.
    pub fn totals(&self) -> (u64, u64) {
        self.totals
    }

    /// Whether the plugin is off for faults.
    pub fn is_off(&self) -> bool {
        self.off.is_some()
    }

    /// Records `fault` at `now`. `stamps` reads the plugin's files, only
    /// when it turns off.
    pub fn record(
        &mut self,
        fault: &Fault,
        stamps: impl FnOnce() -> Stamps,
        now: Instant,
    ) -> Verdict {
        if self.is_off() {
            return Verdict::Ignored;
        }
        match fault {
            Fault::Dead => Verdict::Ignored,
            Fault::CallError(text) => {
                self.write(
                    Level::Warn,
                    &format!("call {}", error_line(&self.name, text)),
                );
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
                match self.errors.len() >= ERROR_LIMIT {
                    true => self.turn_off(OffReason::Errors, stamps()),
                    false => Verdict::Logged,
                }
            }
            Fault::Timeout { budget, file } => {
                let ms = budget.as_millis();
                let line = match file {
                    Some(file) if is_file(file) => format!("timeout: {file} ({ms} ms)"),
                    _ => format!("timeout ({ms} ms)"),
                };
                self.write(Level::Error, &line);
                self.totals.1 += 1;
                self.timeouts += 1;
                match self.timeouts >= TIMEOUT_LIMIT {
                    true => self.turn_off(OffReason::Timeouts, stamps()),
                    false => Verdict::Logged,
                }
            }
            Fault::OutOfMemory | Fault::Panic(_) => {
                // A panic's text is H7's, but may quote the plugin's data.
                let line = match fault {
                    Fault::OutOfMemory => "out of memory",
                    _ => "crash: H7 failed inside the plugin",
                };
                self.write(Level::Error, line);
                let again = (self.crashed).is_some_and(|at| now.duration_since(at) < OOM_WINDOW);
                self.crashed = Some(now);
                match again {
                    true => self.turn_off(OffReason::Crashes, stamps()),
                    false => {
                        self.write(Level::Info, "reloading");
                        Verdict::Reload
                    }
                }
            }
        }
    }

    fn turn_off(&mut self, reason: OffReason, stamps: Stamps) -> Verdict {
        self.off = Some(stamps);
        let why = reason.text();
        self.write(Level::Error, &format!("turned off after {why}"));
        Verdict::Off(format!("{} turned off after {why} · l for log", self.name))
    }

    /// Turns the plugin on again, with a clean record, when it is off and
    /// its files now differ from `stamps`. Whether it did.
    pub fn retry(&mut self, stamps: &Stamps) -> bool {
        if self.off.as_ref().is_none_or(|was| was == stamps) {
            return false;
        }
        self.off = None;
        self.errors.clear();
        self.timeouts = 0;
        self.crashed = None;
        self.write(Level::Info, "on again: its files changed");
        true
    }

    /// Records `problem` at `now`, its message and help cut to
    /// [`PROBLEM_CHARS`]. The notice text when it may show, or `None` when
    /// the rate limit holds it back or the plugin is off (its off notice is
    /// the one notice).
    pub fn problem(&mut self, mut problem: Problem, now: Instant) -> Option<String> {
        cut(&mut problem.message, PROBLEM_CHARS);
        if let Some(help) = problem.help.as_mut() {
            cut(help, PROBLEM_CHARS);
        }
        if self.is_off() {
            problem.shown = false;
            self.keep(problem);
            return None;
        }
        while (self.shown.front()).is_some_and(|&at| now.duration_since(at) >= PROBLEMS_WINDOW) {
            self.shown.pop_front();
        }
        problem.shown = self.shown.len() < PROBLEMS_SHOWN;
        let notice = problem.shown.then(|| problem.text());
        if problem.shown {
            self.shown.push_back(now);
        }
        self.keep(problem);
        notice
    }

    fn keep(&mut self, problem: Problem) {
        if self.problems.len() >= PROBLEMS_KEPT {
            self.problems.pop_front();
        }
        self.problems.push_back(problem);
    }

    /// The last [`PROBLEMS_KEPT`] problems, oldest first.
    pub fn problems(&self) -> &VecDeque<Problem> {
        &self.problems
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
    }

    /// The last [`LOG_LINES`] lines, oldest first.
    pub fn log(&self) -> &VecDeque<LogLine> {
        &self.log
    }
}

/// Cuts `text` to its first `chars` characters.
fn cut(text: &mut String, chars: usize) {
    if let Some((at, _)) = text.char_indices().nth(chars) {
        text.truncate(at);
    }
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
