//! Log (apis/log, design spec 5.4 and 7.4): each plugin's log and its
//! declared problems, from h7-lua's `stats.rs` log ring and `problems.rs`.
//!
//! - `Info`, `Warn` and `Error` only write the plugin's log, which
//!   `/plugins` shows (`l`). They never show in the chat.
//! - `Problem(code, vars)` shows a small notice, `<plugin>/<code>: ...`,
//!   with the level, message and help of `[errors.<code>]` in the
//!   plugin's manifest, `{name}` filled from `vars`. It records the
//!   problem for the plugin's detail page and returns the error value.
//!   `Fail` does the same, then raises it.
//! - Notices share one rate limit per plugin: [`SHOWN`] in [`WINDOW_MS`].
//!   The rest are only recorded.
//! - A code the manifest does not declare still shows, as a warning. While
//!   the plugin is being written (a development build, or a folder's
//!   plugin) its author is also told, once, to declare it.
//! - A problem's message and help are one line each, cut to
//!   [`TEXT_CHARS`], in the notice, the record and the error value.
//!
//! The log is kept across reloads, like the stats it replaces. It is the
//! one log of each plugin: the v2 runtime writes its faults here too
//! ([`LogService::note`]), and `Plugins:Log` reads it
//! ([`LogService::query`]).

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use h7_lua::Problem;
use h7_manifest::ErrorDoc;
use h7_protocol::Level;
use mlua::{Lua, Value};
use serde_json::{Map, Value as Json};

use super::api::{Grant, JsonObject, LogHost, bad_argument, thrown};
use super::{Clock, error_value};

/// Lines kept per plugin.
pub const LOG_LINES: usize = 200;
/// Characters kept of a line's message.
pub const LINE_CHARS: usize = 200;
/// Characters kept of a line's fields, as JSON.
pub const FIELDS_CHARS: usize = 500;
/// Characters kept of a problem's message, and of its help.
pub const TEXT_CHARS: usize = 300;
/// Problems shown per plugin in [`WINDOW_MS`].
pub const SHOWN: usize = 5;
pub const WINDOW_MS: u64 = 10_000;
/// Problems kept per plugin.
pub const KEPT: usize = 50;
/// Undeclared codes remembered per plugin (each is said once).
const UNDECLARED_KEPT: usize = 64;

pub const UNDECLARED_CODE: &str = "h7/undeclared_code";

/// One line of a plugin's log.
#[derive(Debug, Clone, PartialEq)]
pub struct LogLine {
    pub at_ms: u64,
    pub level: Level,
    pub message: String,
    /// The fields, as JSON.
    pub fields: Option<String>,
}

/// The `[errors]` of each plugin's manifest.
pub trait Errors: Send + Sync {
    /// Plugin `plugin`'s `[errors.<code>]`.
    fn doc(&self, plugin: &str, code: &str) -> Option<ErrorDoc>;

    /// Whether plugin `plugin` is being written, so undeclared codes are
    /// pointed out: a development build, or a plugin loaded from a folder.
    fn developing(&self, plugin: &str) -> bool;
}

/// Where problems show: the hub's notices.
pub trait Notices: Send + Sync {
    fn notice(&self, text: String, level: Level);
}

#[derive(Default)]
struct PluginLog {
    /// Each line with its place in the order of writing, over every
    /// plugin.
    lines: VecDeque<(u64, LogLine)>,
    problems: VecDeque<Problem>,
    /// When the shown problems showed, on the monotonic clock.
    shown: VecDeque<u64>,
    undeclared: Vec<String>,
    /// What the last `Fail` raised, `"<code>: <message>"`, until
    /// [`LogService::was_failing`] takes it.
    failing: Option<String>,
}

impl PluginLog {
    fn write(&mut self, seq: &AtomicU64, line: LogLine) {
        if self.lines.len() >= LOG_LINES {
            self.lines.pop_front();
        }
        self.lines
            .push_back((seq.fetch_add(1, Ordering::Relaxed), line));
    }

    /// Whether one more problem may show now; counts it if so.
    fn admit(&mut self, now: u64) -> bool {
        while (self.shown.front()).is_some_and(|t| now.saturating_sub(*t) >= WINDOW_MS) {
            self.shown.pop_front();
        }
        if self.shown.len() >= SHOWN {
            return false;
        }
        self.shown.push_back(now);
        true
    }

    /// Whether the author may still be told about undeclared `code`.
    fn untold(&self, code: &str) -> bool {
        self.undeclared.len() < UNDECLARED_KEPT && !self.undeclared.iter().any(|c| c == code)
    }
}

/// The Log host.
pub struct LogService {
    clock: Arc<dyn Clock>,
    errors: Arc<dyn Errors>,
    notices: Arc<dyn Notices>,
    book: Mutex<BTreeMap<String, PluginLog>>,
    /// The next line's place in the order of writing.
    seq: AtomicU64,
    /// Whether anything reads the log (`Plugins:Log`), so
    /// [`LogService::moved`] has news to give.
    watched: AtomicBool,
    /// [`Self::seq`] when [`LogService::moved`] last looked.
    told: AtomicU64,
}

impl LogService {
    pub fn new(clock: Arc<dyn Clock>, errors: Arc<dyn Errors>, notices: Arc<dyn Notices>) -> Self {
        Self {
            clock,
            errors,
            notices,
            book: Mutex::default(),
            seq: AtomicU64::new(0),
            watched: AtomicBool::new(false),
            told: AtomicU64::new(0),
        }
    }

    fn with<T>(&self, plugin: &str, f: impl FnOnce(&mut PluginLog) -> T) -> T {
        let mut book = match self.book.lock() {
            Ok(book) => book,
            Err(poisoned) => poisoned.into_inner(),
        };
        f(book.entry(plugin.to_string()).or_default())
    }

    /// Plugin `plugin`'s log, oldest first.
    pub fn lines(&self, plugin: &str) -> Vec<LogLine> {
        self.with(plugin, |log| {
            log.lines.iter().map(|(_, l)| l.clone()).collect()
        })
    }

    /// Whether `error`, the error a call of `plugin` ended with, is the
    /// problem its last `Fail` raised and showed already. The runtime
    /// (M3.1) asks before it shows a fault, so an uncaught `Fail` shows
    /// once. Takes the saved text either way.
    pub fn was_failing(&self, plugin: &str, error: &str) -> bool {
        self.with(plugin, |log| log.failing.take())
            .is_some_and(|text| error.contains(&text))
    }

    /// Plugin `plugin`'s last problems, oldest first.
    pub fn problems(&self, plugin: &str) -> Vec<Problem> {
        self.with(plugin, |log| log.problems.iter().cloned().collect())
    }

    /// Every plugin's lines, newest first, at most `limit` (`/plugins`
    /// Logs).
    pub fn recent(&self, limit: usize) -> Vec<(String, LogLine)> {
        (self.query(None, None, limit).into_iter())
            .map(|(name, _, line)| (name, line))
            .collect()
    }

    /// The lines of plugin `plugin` (every plugin's when `None`) at
    /// `level` (any when `None`), newest first, at most `limit`: each with
    /// its plugin and its place in the order of writing (`Plugins:Log`).
    pub fn query(
        &self,
        plugin: Option<&str>,
        level: Option<Level>,
        limit: usize,
    ) -> Vec<(String, u64, LogLine)> {
        let book = match self.book.lock() {
            Ok(book) => book,
            Err(poisoned) => poisoned.into_inner(),
        };
        // In the order written, not by stamp: the wall clock may go back.
        let mut all: Vec<(u64, &str, &LogLine)> = (book.iter())
            .filter(|(name, _)| plugin.is_none_or(|p| p == name.as_str()))
            .flat_map(|(name, log)| log.lines.iter().map(|(seq, l)| (*seq, name.as_str(), l)))
            .filter(|(_, _, l)| level.is_none_or(|level| l.level == level))
            .collect();
        all.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
        (all.into_iter().take(limit))
            .map(|(seq, name, line)| (name.to_string(), seq, line.clone()))
            .collect()
    }

    /// Writes `text`, a line of H7's own about plugin `plugin` (a fault
    /// the runtime saw), to its log at `level`, stamped `at_ms`.
    pub fn note(&self, plugin: &str, at_ms: u64, level: Level, text: &str) {
        let line = LogLine {
            at_ms,
            level,
            message: text.chars().take(LINE_CHARS).collect(),
            fields: None,
        };
        self.with(plugin, |log| log.write(&self.seq, line));
    }

    /// Something reads the log now: [`LogService::moved`] says when it
    /// changes.
    pub fn watch(&self) {
        self.watched.store(true, Ordering::Relaxed);
    }

    /// Whether a line was written since the last time this was asked,
    /// once something reads the log ([`LogService::watch`]). The runtime
    /// asks on each pump, so what reads the log hears of new lines.
    pub fn moved(&self) -> bool {
        if !self.watched.load(Ordering::Relaxed) {
            return false;
        }
        let now = self.seq.load(Ordering::Relaxed);
        self.told.swap(now, Ordering::Relaxed) != now
    }

    fn write(&self, grant: &Grant, level: Level, message: &str, fields: Option<JsonObject>) {
        let fields = fields
            .and_then(|f| serde_json::to_string(&f.0).ok())
            .map(|f| f.chars().take(FIELDS_CHARS).collect());
        let line = LogLine {
            at_ms: self.clock.now_ms(),
            level,
            message: message.chars().take(LINE_CHARS).collect(),
            fields,
        };
        self.with(grant.plugin(), |log| log.write(&self.seq, line));
    }

    /// Shows and records problem `code` of the calling plugin. Returns its
    /// full code and message, and its error value.
    fn raise(
        &self,
        lua: &Lua,
        grant: &Grant,
        code: &str,
        vars: Option<Value>,
    ) -> mlua::Result<(String, String, Value)> {
        let plugin = grant.plugin();
        let own = own_code(plugin, code)?;
        let full = format!("{plugin}/{own}");
        let map = vars_map(vars.as_ref())?;
        let doc = self.errors.doc(plugin, own);
        let message = match (map.get("message"), &doc) {
            // The plugin's own words for this time win over the manifest's.
            (Some(Json::String(message)), _) => one_line(message),
            (_, Some(doc)) if !doc.message.is_empty() => one_line(&fill(&doc.message, &map)),
            _ => full.clone(),
        };
        let help = (doc.as_ref())
            .filter(|d| !d.help.is_empty())
            .map(|d| one_line(&fill(&d.help, &map)));
        let level = doc.as_ref().map_or(Level::Warn, |d| level(d.level));
        let now = self.clock.now_ms();
        // The rate limit runs on the monotonic clock, so setting the
        // system clock back does not hide problems.
        let mono = self.clock.mono_ms();
        let developing = doc.is_none() && self.errors.developing(plugin);
        let (shown, undeclared) = self.with(plugin, |log| {
            let shown = log.admit(mono);
            // Said once, when it can show: a full window keeps it for later.
            let undeclared = developing && log.untold(own) && log.admit(mono);
            if undeclared {
                log.undeclared.push(own.to_string());
            }
            (shown, undeclared)
        });
        if shown {
            let text = match &help {
                Some(help) => format!("{full}: {message} {help}"),
                None => format!("{full}: {message}"),
            };
            self.notices.notice(text, level);
        }
        if undeclared {
            self.notices.notice(
                format!(
                    "{UNDECLARED_CODE}: {plugin} raised {full}, which its plugin.toml does not declare (add [errors.{own}])"
                ),
                Level::Warn,
            );
        }
        let problem = Problem {
            code: full.clone(),
            level,
            message: message.clone(),
            help,
            declared: doc.is_some(),
            shown,
            at: SystemTime::UNIX_EPOCH + Duration::from_millis(now),
        };
        let line = LogLine {
            at_ms: now,
            level,
            message: format!("{full}: {message}")
                .chars()
                .take(LINE_CHARS)
                .collect(),
            fields: None,
        };
        self.with(plugin, |log| {
            if log.problems.len() >= KEPT {
                log.problems.pop_front();
            }
            log.problems.push_back(problem);
            log.write(&self.seq, line);
        });
        let value = error_value(lua, &full, &message, vars.filter(|v| !v.is_nil()))?;
        Ok((full, message, value))
    }
}

/// The part of `code` after `<plugin>/`: a plugin raises only its own.
fn own_code<'a>(plugin: &str, code: &'a str) -> mlua::Result<&'a str> {
    let own = match code.split_once('/') {
        None => code,
        Some((owner, rest)) if owner == plugin => rest,
        Some(_) => {
            return Err(bad_argument(format!(
                "code {code:?} belongs to another plugin; use one of your own, such as \"not_found\""
            )));
        }
    };
    if !h7_manifest::valid_local_code(own) {
        return Err(bad_argument(format!(
            "code {code:?} must be lowercase letters, digits and _"
        )));
    }
    Ok(own)
}

/// A problem's vars: nil or a table keyed by names. Strings, numbers
/// and booleans keep their value; anything else (a caught error, a
/// function, a table with `__tostring`) is kept as its `tostring` text,
/// so it can still fill `{name}`. A plain table is left out.
fn vars_map(vars: Option<&Value>) -> mlua::Result<Map<String, Json>> {
    let table = match vars {
        None | Some(Value::Nil) => return Ok(Map::new()),
        Some(Value::Table(table)) => table,
        Some(other) => {
            return Err(bad_argument(format!(
                "vars is a table, not a {}",
                other.type_name()
            )));
        }
    };
    let mut map = Map::new();
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let Value::String(key) = key else {
            return Err(bad_argument("vars is a table of names to values"));
        };
        let value = match value {
            Value::String(s) => Json::String(s.to_string_lossy()),
            Value::Boolean(b) => Json::Bool(b),
            Value::Integer(n) => Json::from(n),
            Value::Number(n) => serde_json::Number::from_f64(n)
                .map_or_else(|| Json::String(n.to_string()), Json::Number),
            Value::Table(t) if !has_tostring(&t) => continue,
            other => match other.to_string() {
                Ok(text) => Json::String(text),
                Err(_) => continue,
            },
        };
        map.insert(key.to_string_lossy(), value);
    }
    Ok(map)
}

/// Whether `table` has a `__tostring` metamethod.
fn has_tostring(table: &mlua::Table) -> bool {
    (table.metatable()).is_some_and(|m| m.contains_key("__tostring").unwrap_or(false))
}

/// `text` on one line (line breaks and tabs become spaces), at most
/// [`TEXT_CHARS`] characters.
fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(TEXT_CHARS).collect()
}

/// `template` with each `{name}` replaced by `vars.name` when that is a
/// string, number or boolean; anything else stays as written.
fn fill(template: &str, vars: &Map<String, Json>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &after[..close];
        match vars.get(name) {
            Some(Json::String(s)) => out.push_str(s),
            Some(v @ (Json::Number(_) | Json::Bool(_))) => out.push_str(&v.to_string()),
            _ => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

fn level(level: h7_manifest::Level) -> Level {
    match level {
        h7_manifest::Level::Info => Level::Info,
        h7_manifest::Level::Warn => Level::Warn,
        h7_manifest::Level::Error => Level::Error,
    }
}

impl LogHost for LogService {
    fn info(
        &self,
        _: &Lua,
        grant: &Grant,
        message: String,
        fields: Option<JsonObject>,
    ) -> mlua::Result<()> {
        self.write(grant, Level::Info, &message, fields);
        Ok(())
    }

    fn warn(
        &self,
        _: &Lua,
        grant: &Grant,
        message: String,
        fields: Option<JsonObject>,
    ) -> mlua::Result<()> {
        self.write(grant, Level::Warn, &message, fields);
        Ok(())
    }

    fn error(
        &self,
        _: &Lua,
        grant: &Grant,
        message: String,
        fields: Option<JsonObject>,
    ) -> mlua::Result<()> {
        self.write(grant, Level::Error, &message, fields);
        Ok(())
    }

    fn problem(
        &self,
        lua: &Lua,
        grant: &Grant,
        code: String,
        vars: Option<Value>,
    ) -> mlua::Result<Value> {
        self.raise(lua, grant, &code, vars)
            .map(|(_, _, value)| value)
    }

    fn fail(
        &self,
        lua: &Lua,
        grant: &Grant,
        code: String,
        vars: Option<Value>,
    ) -> mlua::Result<std::convert::Infallible> {
        let (code, message, _) = self.raise(lua, grant, &code, vars)?;
        // The same text `thrown` raises.
        let text = format!("{code}: {message}");
        self.with(grant.plugin(), |log| log.failing = Some(text));
        Err(thrown(&code, message))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::services::FakeClock;

    #[derive(Default)]
    struct Seen(Mutex<Vec<(String, Level)>>);

    impl Notices for Seen {
        fn notice(&self, text: String, level: Level) {
            self.0.lock().unwrap().push((text, level));
        }
    }

    impl Seen {
        fn take(&self) -> Vec<(String, Level)> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    struct Catalog;

    impl Errors for Catalog {
        fn doc(&self, plugin: &str, code: &str) -> Option<ErrorDoc> {
            (plugin == "demo" && code == "no_repo").then(|| ErrorDoc {
                level: h7_manifest::Level::Error,
                message: "no repository in {path}".into(),
                help: "Run git init.".into(),
            })
        }

        fn developing(&self, plugin: &str) -> bool {
            plugin == "demo"
        }
    }

    struct Vm {
        lua: Lua,
        host: Arc<LogService>,
        seen: Arc<Seen>,
        clock: FakeClock,
    }

    /// A VM of plugin `demo` with `Log` as `h7:GetService("Log")` gives it.
    fn vm() -> Vm {
        let lua = Lua::new();
        let clock = FakeClock::at(5_000);
        let seen = Arc::new(Seen::default());
        let host = Arc::new(LogService::new(
            Arc::new(clock.clone()),
            Arc::new(Catalog),
            seen.clone(),
        ));
        let t = lua.create_table().unwrap();
        let grant = Arc::new(Grant::new("demo"));
        macro_rules! method {
            ($name:literal, $args:ty, |$lua:ident, $h:ident, $g:ident, $a:pat_param| $body:expr) => {{
                let ($h, $g) = (Arc::clone(&host), Arc::clone(&grant));
                let f = lua
                    .create_function(move |$lua, (_this, $a): (Value, $args)| $body)
                    .unwrap();
                t.set($name, f).unwrap();
            }};
        }
        method!("Info", (String, Option<JsonObject>), |l, h, g, (m, f)| h
            .info(l, &g, m, f));
        method!("Warn", (String, Option<JsonObject>), |l, h, g, (m, f)| h
            .warn(l, &g, m, f));
        method!("Error", (String, Option<JsonObject>), |l, h, g, (m, f)| h
            .error(l, &g, m, f));
        method!("Problem", (String, Option<Value>), |l, h, g, (c, v)| h
            .problem(l, &g, c, v));
        method!(
            "Fail",
            (String, Option<Value>),
            |l, h, g, (c, v)| match h.fail(l, &g, c, v) {
                Ok(never) => match never {},
                Err(err) => Err::<(), mlua::Error>(err),
            }
        );
        lua.globals().set("Log", t).unwrap();
        Vm {
            lua,
            host,
            seen,
            clock,
        }
    }

    fn run(vm: &Vm, code: &str) {
        vm.lua.load(code).exec().unwrap();
    }

    #[test]
    fn info_warn_and_error_write_the_log_only() {
        let vm = vm();
        run(
            &vm,
            r#"Log:Info("started", {n = 2}); Log:Warn("slow"); Log:Error("gave up")"#,
        );
        let lines = vm.host.lines("demo");
        let levels: Vec<Level> = lines.iter().map(|l| l.level).collect();
        assert_eq!(levels, [Level::Info, Level::Warn, Level::Error]);
        assert_eq!(lines[0].message, "started");
        assert_eq!(lines[0].fields.as_deref(), Some(r#"{"n":2}"#));
        assert_eq!(lines[0].at_ms, 5_000);
        assert!(vm.seen.take().is_empty());
        assert!(vm.host.lines("other").is_empty());
    }

    #[test]
    fn the_log_keeps_the_last_lines_cut_to_size() {
        let vm = vm();
        run(
            &vm,
            &format!("for i = 1, {} do Log:Info('line ' .. i) end", LOG_LINES + 2),
        );
        run(
            &vm,
            "Log:Info(string.rep('x', 1000), {s = string.rep('y', 1000)})",
        );
        let lines = vm.host.lines("demo");
        assert_eq!(lines.len(), LOG_LINES);
        assert_eq!(lines[0].message, "line 4");
        let last = lines.last().unwrap();
        assert_eq!(last.message.len(), LINE_CHARS);
        assert_eq!(last.fields.as_ref().unwrap().len(), FIELDS_CHARS);
    }

    #[test]
    fn a_declared_problem_shows_its_filled_message_and_is_recorded() {
        let vm = vm();
        let (code, message, path): (String, String, String) = vm
            .lua
            .load(r#"local e = Log:Problem("no_repo", {path = "/x"}); return e.code, e.message, e.vars.path"#)
            .eval()
            .unwrap();
        assert_eq!(code, "demo/no_repo");
        assert_eq!(message, "no repository in /x");
        assert_eq!(path, "/x");
        assert_eq!(
            vm.seen.take(),
            [(
                "demo/no_repo: no repository in /x Run git init.".to_string(),
                Level::Error
            )]
        );
        let problems = vm.host.problems("demo");
        assert_eq!(problems.len(), 1);
        assert!(problems[0].declared && problems[0].shown);
        assert_eq!(problems[0].help.as_deref(), Some("Run git init."));
        let line = vm.host.lines("demo").pop().unwrap();
        assert_eq!(line.message, "demo/no_repo: no repository in /x");
        assert_eq!(line.level, Level::Error);
    }

    #[test]
    fn problems_are_rate_limited_per_plugin() {
        let vm = vm();
        run(
            &vm,
            &format!(
                "for i = 1, {} do Log:Problem('demo/no_repo') end",
                SHOWN + 1
            ),
        );
        assert_eq!(vm.seen.take().len(), SHOWN);
        let problems = vm.host.problems("demo");
        assert_eq!(problems.len(), SHOWN + 1);
        assert!(!problems.last().unwrap().shown);
        vm.clock.advance(WINDOW_MS);
        run(&vm, "Log:Problem('no_repo')");
        assert_eq!(vm.seen.take().len(), 1);
    }

    #[test]
    fn setting_the_clock_back_does_not_hide_problems() {
        let vm = vm();
        run(
            &vm,
            &format!("for i = 1, {SHOWN} do Log:Problem('no_repo') end"),
        );
        assert_eq!(vm.seen.take().len(), SHOWN);
        vm.clock.set_wall(0);
        vm.clock.advance(WINDOW_MS);
        run(&vm, "Log:Problem('no_repo')");
        assert_eq!(vm.seen.take().len(), 1);
    }

    #[test]
    fn an_undeclared_code_is_a_warning_and_its_author_is_told_once() {
        let vm = vm();
        run(&vm, r#"Log:Problem("oops", {message = "it broke"})"#);
        let seen = vm.seen.take();
        assert_eq!(seen[0], ("demo/oops: it broke".to_string(), Level::Warn));
        assert!(seen[1].0.starts_with(UNDECLARED_CODE), "{seen:?}");
        assert!(seen[1].0.contains("[errors.oops]"));
        run(&vm, r#"Log:Problem("oops")"#);
        assert_eq!(
            vm.seen.take(),
            [("demo/oops: demo/oops".to_string(), Level::Warn)]
        );
        assert!(!vm.host.problems("demo")[0].declared);
    }

    #[test]
    fn fail_records_the_problem_then_raises_it() {
        let vm = vm();
        let err = (vm.lua.load(r#"Log:Fail("no_repo", {path = "/y"})"#))
            .exec()
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("demo/no_repo: no repository in /y"),
            "{err}"
        );
        assert_eq!(vm.host.problems("demo").len(), 1);
        assert_eq!(vm.seen.take().len(), 1);
    }

    #[test]
    fn an_uncaught_fail_was_shown_already() {
        let vm = vm();
        let err = (vm.lua.load(r#"Log:Fail("no_repo", {path = "/y"})"#))
            .exec()
            .unwrap_err()
            .to_string();
        assert!(vm.host.was_failing("demo", &err), "{err}");
        assert!(!vm.host.was_failing("demo", &err));
        let _ = vm.lua.load(r#"Log:Fail("no_repo", {path = "/y"})"#).exec();
        assert!(!vm.host.was_failing("demo", "demo/other: something else"));
        assert!(!vm.host.was_failing("other", &err));
    }

    #[test]
    fn vars_may_hold_a_caught_error_or_a_function() {
        let vm = vm();
        // A host error caught by pcall is userdata, not a JSON value.
        vm.lua
            .create_function(|_, ()| Err::<(), _>(mlua::Error::runtime("disk full")))
            .and_then(|f| vm.lua.globals().set("boom", f))
            .unwrap();
        let (message, same): (String, bool) = (vm.lua.load(
            r#"local ok, err = pcall(boom)
               local vars = {path = err, f = print, t = {1}}
               local e = Log:Problem("no_repo", vars)
               return e.message, e.vars == vars"#,
        ))
        .eval()
        .unwrap();
        assert!(message.starts_with("no repository in "), "{message}");
        assert!(message.contains("disk full"), "{message}");
        assert!(same);
        assert_eq!(vm.host.problems("demo").len(), 1);
        let err = (vm
            .lua
            .load(r#"local ok, err = pcall(boom); Log:Fail("oops", {message = err, f = print})"#))
        .exec()
        .unwrap_err();
        assert!(err.to_string().contains("demo/oops: "), "{err}");
        assert!(err.to_string().contains("disk full"), "{err}");
        assert_eq!(vm.host.problems("demo").len(), 2);
    }

    #[test]
    fn only_own_well_formed_codes_are_accepted() {
        let vm = vm();
        for code in ["Bad", "other/x", "", "demo/", "a b"] {
            let err = (vm.lua.load(format!("Log:Problem({code:?})")))
                .exec()
                .unwrap_err();
            assert!(err.to_string().contains("h7/bad_argument"), "{code}: {err}");
        }
        let err = vm.lua.load("Log:Problem('no_repo', 3)").exec().unwrap_err();
        assert!(err.to_string().contains("h7/bad_argument"), "{err}");
        assert!(vm.host.problems("demo").is_empty());
    }

    #[test]
    fn recent_interleaves_every_plugin_newest_first() {
        let vm = vm();
        let other = Grant::new("other");
        run(&vm, "Log:Info('a1')");
        vm.clock.advance(10);
        vm.host.write(&other, Level::Info, "b1", None);
        vm.clock.advance(10);
        run(&vm, "Log:Info('a2')");
        let recent: Vec<String> = (vm.host.recent(10).into_iter())
            .map(|(plugin, line)| format!("{plugin}:{}", line.message))
            .collect();
        assert_eq!(recent, ["demo:a2", "other:b1", "demo:a1"]);
        assert_eq!(vm.host.recent(1).len(), 1);
    }

    #[test]
    fn query_narrows_by_plugin_and_level_and_holds_the_runtime_notes() {
        let vm = vm();
        run(&vm, "Log:Info('a1')");
        run(&vm, "Log:Warn('a2', { n = 1 })");
        vm.host
            .note("demo", 7, Level::Error, "error: src/init.luau:3");
        vm.host.write(&Grant::new("other"), Level::Warn, "b1", None);
        let texts = |lines: Vec<(String, u64, LogLine)>| -> Vec<String> {
            (lines.into_iter())
                .map(|(plugin, _, line)| format!("{plugin}:{}", line.message))
                .collect()
        };
        assert_eq!(
            texts(vm.host.query(Some("demo"), None, 10)),
            ["demo:error: src/init.luau:3", "demo:a2", "demo:a1"]
        );
        assert_eq!(
            texts(vm.host.query(None, Some(Level::Warn), 10)),
            ["other:b1", "demo:a2"]
        );
        assert_eq!(texts(vm.host.query(Some("demo"), None, 1)).len(), 1);
        let seqs: Vec<u64> = (vm.host.query(None, None, 10).into_iter())
            .map(|(_, seq, _)| seq)
            .collect();
        assert!(seqs.windows(2).all(|w| w[0] > w[1]), "{seqs:?}");
    }

    #[test]
    fn moved_says_a_line_came_only_once_something_reads_the_log() {
        let vm = vm();
        run(&vm, "Log:Info('a1')");
        assert!(!vm.host.moved(), "nothing reads the log yet");
        vm.host.watch();
        assert!(vm.host.moved());
        assert!(!vm.host.moved());
        run(&vm, "Log:Info('a2')");
        assert!(vm.host.moved());
        assert!(!vm.host.moved());
    }

    #[test]
    fn recent_keeps_the_order_written_when_the_clock_goes_back() {
        let vm = vm();
        run(&vm, "Log:Info('a1')");
        vm.clock.set_wall(0);
        vm.host.write(&Grant::new("other"), Level::Info, "b1", None);
        let recent: Vec<String> = (vm.host.recent(10).into_iter())
            .map(|(plugin, line)| format!("{plugin}:{}", line.message))
            .collect();
        assert_eq!(recent, ["other:b1", "demo:a1"]);
    }

    #[test]
    fn fill_replaces_known_names_only() {
        let vars: Map<String, Json> =
            serde_json::from_str(r#"{"a": "x", "n": 3, "t": {"k": 1}}"#).unwrap();
        assert_eq!(fill("{a} {n} {t} {b} {", &vars), "x 3 {t} {b} {");
    }

    #[test]
    fn only_a_plugin_being_written_hears_of_undeclared_codes() {
        let vm = vm();
        vm.host
            .raise(&vm.lua, &Grant::new("shipped"), "oops", None)
            .unwrap();
        assert_eq!(
            vm.seen.take(),
            [("shipped/oops: shipped/oops".to_string(), Level::Warn)]
        );
    }

    #[test]
    fn the_undeclared_hint_waits_for_a_free_window() {
        let vm = vm();
        run(
            &vm,
            &format!("for i = 1, {SHOWN} do Log:Problem('no_repo') end"),
        );
        vm.seen.take();
        run(&vm, "Log:Problem('oops')");
        assert!(vm.seen.take().is_empty());
        vm.clock.advance(WINDOW_MS);
        run(&vm, "Log:Problem('oops')");
        let seen = vm.seen.take();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen[1].0.starts_with(UNDECLARED_CODE), "{seen:?}");
    }

    #[test]
    fn problem_text_is_one_line_cut_to_size() {
        let vm = vm();
        let message: String = (vm.lua.load(
            "return Log:Problem('no_repo', {path = 'a\\nb' .. string.rep('x', 1000)}).message",
        ))
        .eval()
        .unwrap();
        assert_eq!(message.chars().count(), TEXT_CHARS);
        assert!(message.starts_with("no repository in a b"), "{message}");
        let (text, _) = vm.seen.take().pop().unwrap();
        assert!(!text.contains('\n'));
        assert!(text.len() < 2 * TEXT_CHARS, "{}", text.len());
        let problem = vm.host.problems("demo").pop().unwrap();
        assert_eq!(problem.message, message);
        run(&vm, "Log:Problem('oops', {message = 'two\\r\\nlines'})");
        assert_eq!(vm.host.problems("demo").pop().unwrap().message, "two lines");
    }
}
