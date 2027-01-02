//! Plugin reports, client side (plugin API v3 17.6): the daily batch the
//! `telemetry` plugin sends to `/api/plugin-reports` for the author
//! dashboard.
//!
//! - Off by default. The host counts only while the `telemetry` plugin's
//!   setting `plugin_reports` is on ([`Reports::set_on`]); turning it off
//!   drops every count.
//! - Only registry plugins with a tier from the signed index are counted
//!   ([`reportable`]). Dev folders, forks, agent-written plugins (which run
//!   from a dev folder) and plugins installed from a path never are: the
//!   host decides at each load ([`Reports::loaded`]) and checks again when
//!   it builds the batch.
//! - What is counted, per plugin and version: the codes of the errors it
//!   raised, where it raised them (plugin file, line and function name),
//!   the calls the Warden refused it by tool, its `health()` runs and
//!   errors, and its hook faults and timeouts by point.
//! - The error text is redacted before it reaches here, by the same
//!   redactor as the plugin log ([`h7_plugins_runtime::fault::Fault::redacted`]).
//!   Then only what matches a strict pattern is kept ([`clean`]): a code,
//!   a tool, a point, a plugin file and line, a function name. Every
//!   free-text field is dropped, so no message, path, setting value or
//!   thread id can reach a batch.
//! - Once a day [`Reports::take`] hands the counts over and starts again.
//!   Before the day is up it gives an empty batch with the time it is due.
//!   The counts live in memory: a restart starts a new day.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_errors::{Class, codes};
use h7_services_api::pb::plugins::{
    PluginReport, ReportBatch, ReportCount, ReportFrame, ReportHook,
};
use regex_lite::Regex;

use crate::actor::Origin;

/// The plugin whose setting turns reports on, and that may read them.
pub const TELEMETRY: &str = "telemetry";
/// Its setting.
pub const SETTING: &str = "plugin_reports";
/// One batch a day.
pub const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The collector's limits (`site/api/_lib/plugin_reports.mjs`): past
/// them it refuses the whole batch, so a batch keeps the largest entries.
pub const MAX_PLUGINS: usize = 64;
pub const MAX_CODES: usize = 64;
pub const MAX_FRAMES: usize = 32;
pub const MAX_TOOLS: usize = 64;
pub const MAX_HOOKS: usize = 32;
/// The largest count the collector takes in any field.
pub const MAX_COUNT: u64 = 1_000_000;
/// The most keys one table of one plugin version keeps while counting.
/// Past it a new key is skipped and known ones still count.
const KEEP: usize = 256;

/// What one plugin version did wrong since the last batch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    /// The codes of the errors it raised.
    pub codes: BTreeMap<String, u64>,
    /// Where it raised them: (`file:line`, function name).
    pub frames: BTreeMap<(String, String), u64>,
    /// The calls the Warden refused it, by tool.
    pub refusals: BTreeMap<String, u64>,
    pub health_runs: u64,
    pub health_errors: u64,
    /// Its hook faults and timeouts, by point.
    pub hooks: BTreeMap<String, (u64, u64)>,
}

/// A plugin the host may report on now: its version and the class of
/// each of its own codes, by the name after the slash.
#[derive(Debug, Clone, Default)]
pub struct Listed {
    pub version: String,
    pub classes: BTreeMap<String, Class>,
}

#[derive(Debug, Default)]
struct Inner {
    on: bool,
    /// When the counts of the next batch started.
    since_ms: u64,
    /// The version each plugin loaded last, while it may be counted.
    current: BTreeMap<String, String>,
    /// By plugin and version.
    tallies: BTreeMap<(String, String), Tally>,
}

/// The host's counts for the daily plugin report. One per plugin host,
/// in its [`crate::books::Books`].
#[derive(Debug, Default)]
pub struct Reports {
    inner: Mutex<Inner>,
}

/// The wall clock in Unix milliseconds.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Whether the `telemetry` plugin's settings `values` turn reports on.
pub fn on_in(values: &BTreeMap<String, serde_json::Value>) -> bool {
    values.get(SETTING) == Some(&serde_json::Value::Bool(true))
}

/// Whether a plugin from `origin` with the index tier `tier` is reported:
/// a registry plugin whose tier came from the signed index. A dev folder
/// (forks and agent-written plugins among them) or an install with no
/// tier (a path, a private source) never is.
pub fn reportable(origin: Origin, tier: &str) -> bool {
    origin == Origin::Registry && matches!(tier, "official" | "verified" | "community")
}

fn bump<K: Ord>(table: &mut BTreeMap<K, u64>, key: K) {
    if table.len() >= KEEP && !table.contains_key(&key) {
        return;
    }
    let n = table.entry(key).or_default();
    *n = n.saturating_add(1);
}

impl Reports {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The setting is `on` as of `now_ms`. Turning it on starts a day;
    /// turning it off drops every count.
    pub fn set_on(&self, on: bool, now_ms: u64) {
        let mut g = self.lock();
        if on && !g.on {
            g.since_ms = now_ms;
        }
        if !on {
            g.tallies.clear();
        }
        g.on = on;
    }

    /// Whether the setting is on.
    pub fn is_on(&self) -> bool {
        self.lock().on
    }

    /// `plugin` loaded at `version`. It is counted from now on only when
    /// it is `reportable`.
    pub fn loaded(&self, plugin: &str, version: &str, reportable: bool) {
        let mut g = self.lock();
        if reportable {
            g.current.insert(plugin.to_string(), version.to_string());
        } else {
            g.current.remove(plugin);
        }
    }

    /// Runs `f` on the tally of `plugin`'s current version, while the
    /// setting is on and the plugin may be counted.
    fn with(&self, plugin: &str, f: impl FnOnce(&mut Tally)) {
        let mut g = self.lock();
        if !g.on {
            return;
        }
        let Some(version) = g.current.get(plugin).cloned() else {
            return;
        };
        f(g.tallies.entry((plugin.to_string(), version)).or_default());
    }

    /// `plugin` raised an error whose text, redacted already, is `text`:
    /// its code and frames are counted, nothing else of it.
    pub fn error(&self, plugin: &str, text: &str) {
        let code = code_of(text);
        let frames = frames_of(text);
        self.with(plugin, |t| {
            bump(&mut t.codes, code);
            for frame in frames {
                bump(&mut t.frames, frame);
            }
        });
    }

    /// The Warden refused `plugin` a call that needs `tool`.
    pub fn refused(&self, plugin: &str, tool: &str) {
        let tool = tool.to_string();
        self.with(plugin, |t| bump(&mut t.refusals, tool));
    }

    /// `plugin`'s health() ran; `error` when it gave an error item or
    /// timed out.
    pub fn health(&self, plugin: &str, error: bool) {
        self.with(plugin, |t| {
            t.health_runs = t.health_runs.saturating_add(1);
            if error {
                t.health_errors = t.health_errors.saturating_add(1);
            }
        });
    }

    /// `plugin`'s hook at `point` faulted; `timeout` when it ran past the
    /// chain's deadline.
    pub fn hook(&self, plugin: &str, point: &str, timeout: bool) {
        self.with(plugin, |t| {
            if t.hooks.len() >= KEEP && !t.hooks.contains_key(point) {
                return;
            }
            let row = t.hooks.entry(point.to_string()).or_default();
            if timeout {
                row.1 = row.1.saturating_add(1);
            } else {
                row.0 = row.0.saturating_add(1);
            }
        });
    }

    /// The batch as of `now_ms`, for H7 `h7` on `os`. `listed` holds the
    /// plugins that may be reported now, by name. Off, it is empty with no
    /// due time. Before the day is up, it is empty with the due time.
    /// Once due, it takes every count and a new day starts.
    pub fn take(
        &self,
        now_ms: u64,
        h7: &str,
        os: &str,
        listed: &BTreeMap<String, Listed>,
    ) -> ReportBatch {
        let mut batch = ReportBatch {
            h7: h7.to_string(),
            os: os.to_string(),
            plugins: Vec::new(),
            next_ms: None,
        };
        let tallies = {
            let mut g = self.lock();
            if !g.on {
                return batch;
            }
            let due = g.since_ms.saturating_add(DAY_MS);
            if now_ms < due {
                batch.next_ms = Some(due);
                return batch;
            }
            g.since_ms = now_ms;
            std::mem::take(&mut g.tallies)
        };
        batch.next_ms = Some(now_ms.saturating_add(DAY_MS));
        let mut plugins: Vec<PluginReport> = tallies
            .into_iter()
            .filter_map(|((name, version), t)| {
                let l = listed.get(&name)?;
                report(&name, &version, &l.classes, t)
            })
            .collect();
        // The collector takes at most MAX_PLUGINS: the busiest go first.
        plugins.sort_by_key(|p| std::cmp::Reverse(weight(p)));
        plugins.truncate(MAX_PLUGINS);
        plugins.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
        batch.plugins = plugins;
        batch
    }
}

/// How much a report holds, to keep the busiest when there are too many.
fn weight(p: &PluginReport) -> u64 {
    fn sum(rows: &[ReportCount]) -> u64 {
        rows.iter().map(|r| r.count).sum()
    }
    sum(&p.author)
        + sum(&p.h7)
        + sum(&p.refusals)
        + p.health_errors
        + (p.hooks.iter()).map(|h| h.faults + h.timeouts).sum::<u64>()
}

/// One plugin version's report, with only what [`clean`] keeps. None
/// when nothing is left, or the name or version is not one the
/// collector takes.
pub fn report(
    name: &str,
    version: &str,
    classes: &BTreeMap<String, Class>,
    t: Tally,
) -> Option<PluginReport> {
    if !clean::name(name) || !clean::version(version) {
        return None;
    }
    let (mut author, mut h7) = (Vec::new(), Vec::new());
    for (code, n) in t.codes {
        if !clean::code(&code) {
            continue;
        }
        let row = ReportCount {
            key: code.clone(),
            count: n.min(MAX_COUNT),
        };
        match crate::health::class_of(name, classes, &code) {
            Some(Class::Plugin) => author.push(row),
            Some(Class::H7) => h7.push(row),
            // The world's or the person's: not the author's to see.
            _ => {}
        }
    }
    let frames = top(
        (t.frames.into_iter())
            .filter(|((at, f), _)| clean::at(at) && clean::function(f))
            .map(|((at, f), n)| ReportFrame {
                at,
                name: f,
                count: n.min(MAX_COUNT),
            })
            .collect(),
        MAX_FRAMES,
        |f| f.count,
    );
    let refusals = counts(t.refusals, clean::tool, MAX_TOOLS);
    let hooks = top(
        (t.hooks.into_iter())
            .filter(|(p, _)| clean::point(p))
            .map(|(point, (faults, timeouts))| ReportHook {
                point,
                faults: faults.min(MAX_COUNT),
                timeouts: timeouts.min(MAX_COUNT),
            })
            .collect(),
        MAX_HOOKS,
        |h| h.faults + h.timeouts,
    );
    let runs = t.health_runs.min(MAX_COUNT);
    let report = PluginReport {
        name: name.to_string(),
        version: version.to_string(),
        author: top(author, MAX_CODES, |r| r.count),
        h7: top(h7, MAX_CODES, |r| r.count),
        frames,
        refusals,
        health_runs: runs,
        health_errors: t.health_errors.min(runs),
        hooks,
    };
    let empty = report.author.is_empty()
        && report.h7.is_empty()
        && report.refusals.is_empty()
        && report.health_errors == 0
        && report.hooks.is_empty();
    (!empty).then_some(report)
}

/// The rows of `table` whose key `keep` allows, the largest `limit`.
fn counts(table: BTreeMap<String, u64>, keep: fn(&str) -> bool, limit: usize) -> Vec<ReportCount> {
    let rows = (table.into_iter())
        .filter(|(k, _)| keep(k))
        .map(|(key, n)| ReportCount {
            key,
            count: n.min(MAX_COUNT),
        })
        .collect();
    top(rows, limit, |r| r.count)
}

/// The `limit` largest of `rows` by `by`, in their first order when equal.
fn top<T>(mut rows: Vec<T>, limit: usize, by: impl Fn(&T) -> u64) -> Vec<T> {
    rows.sort_by_key(|r| std::cmp::Reverse(by(r)));
    rows.truncate(limit);
    rows
}

/// The code an error's text starts with, after Luau's `place:line: `; an
/// error with no code is `h7/plugin_error`, the author's.
pub fn code_of(text: &str) -> String {
    let first = text.lines().next().unwrap_or_default();
    let body = strip_place(first).unwrap_or(first);
    match body.split_once(':') {
        Some((code, _)) if clean::code(code) => code.to_string(),
        _ => codes::PLUGIN_ERROR.to_string(),
    }
}

/// `text` after a leading `place:line: `, if it has one.
fn strip_place(text: &str) -> Option<&str> {
    for (i, _) in text.match_indices(':') {
        let after = &text[i + 1..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after[digits..].starts_with(": ") {
            return Some(&after[digits + 2..]);
        }
        if after.starts_with(' ') {
            return None;
        }
    }
    None
}

/// The frames an error's text names inside the plugin, each a
/// `<file>.luau:<line>` and a function name (`?` when there is none): the
/// place the error was raised, at the very start of its first line, then
/// each line of the traceback Luau added after the last
/// `stack traceback:`. Nothing else of the message is read, so a path or
/// a name inside it is never taken for a frame. A file that is not inside
/// the plugin (an absolute path, `..`, H7's own chunks) is skipped, and a
/// name the collector would not take is `?`.
pub fn frames_of(text: &str) -> Vec<(String, String)> {
    static PLACE: OnceLock<Option<Regex>> = OnceLock::new();
    static FRAME: OnceLock<Option<Regex>> = OnceLock::new();
    let place = PLACE
        .get_or_init(|| Regex::new(r"^@?([A-Za-z0-9_./-]+\.luau):([0-9]{1,6}):").ok())
        .as_ref();
    let frame = FRAME
        .get_or_init(|| {
            Regex::new(r#"(?:^|[\s@"'<(\[])([A-Za-z0-9_./-]+\.luau):([0-9]{1,6})"#).ok()
        })
        .as_ref();
    let (Some(place), Some(frame)) = (place, frame) else {
        return Vec::new();
    };
    let (head, trace) = text.rsplit_once("\nstack traceback:").unwrap_or((text, ""));
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |at: String, name: String| {
        if clean::at(&at)
            && out.len() < MAX_FRAMES
            && !out.iter().any(|(a, f)| *a == at && *f == name)
        {
            out.push((at, name));
        }
    };
    let first = head.lines().next().unwrap_or_default();
    if let Some(c) = place.captures(first)
        && let (Some(file), Some(n)) = (c.get(1), c.get(2))
    {
        add(format!("{}:{}", file.as_str(), n.as_str()), "?".to_string());
    }
    for line in trace.lines() {
        let Some(c) = frame.captures(line) else {
            continue;
        };
        let (Some(file), Some(n)) = (c.get(1), c.get(2)) else {
            continue;
        };
        let name = function_on(&line[n.end()..]);
        add(format!("{}:{}", file.as_str(), n.as_str()), name);
    }
    out
}

/// The function name a traceback line gives after its place: Luau's
/// `function push`, Lua's `in function 'push'` or `in local 'push'`.
fn function_on(rest: &str) -> String {
    let name = if let Some(i) = rest.find("function ") {
        rest[i + "function ".len()..].split_whitespace().next()
    } else if let Some(i) = rest.find(" '") {
        rest[i + 2..].split('\'').next()
    } else {
        None
    };
    let name = name
        .unwrap_or_default()
        .trim_matches(|c| c == '\'' || c == '"' || c == '<' || c == '>');
    if clean::function(name) && !name.contains(".luau") {
        name.to_string()
    } else {
        "?".to_string()
    }
}

/// The patterns a batch's strings must match, the collector's own
/// (`site/api/_lib/plugin_reports.mjs`). Anything else is dropped: it
/// could be free text.
pub mod clean {
    fn all(s: &str, min: usize, max: usize, ok: impl Fn(u8) -> bool) -> bool {
        (min..=max).contains(&s.len()) && s.bytes().all(ok)
    }

    fn lower(b: u8) -> bool {
        b.is_ascii_lowercase() || b.is_ascii_digit()
    }

    /// A plugin name: `git`.
    pub fn name(s: &str) -> bool {
        s.as_bytes().first().is_some_and(|b| lower(*b))
            && all(s, 1, 64, |b| lower(b) || b == b'_' || b == b'-')
    }

    /// A version: `1.2.0`.
    pub fn version(s: &str) -> bool {
        all(s, 1, 64, |b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-')
        })
    }

    /// An error code: `git/push_failed`, `h7/plugin_error`.
    pub fn code(s: &str) -> bool {
        let parts: Vec<&str> = s.split('/').collect();
        parts.len() >= 2
            && parts.iter().all(|p| !p.is_empty())
            && all(s, 3, 128, |b| {
                lower(b) || matches!(b, b'_' | b'.' | b'-' | b'/')
            })
    }

    /// A tool: `git:write`.
    pub fn tool(s: &str) -> bool {
        all(s, 1, 64, |b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-')
        })
    }

    /// A hook point: `tool.check`.
    pub fn point(s: &str) -> bool {
        all(s, 1, 64, |b| {
            lower(b) || matches!(b, b'_' | b'.' | b':' | b'-')
        })
    }

    /// A plugin file and line: `src/init.luau:12`. Never an absolute
    /// path or one that climbs out with `..`.
    pub fn at(s: &str) -> bool {
        let Some((file, line)) = s.rsplit_once(':') else {
            return false;
        };
        !file.starts_with('/')
            && !file.contains("..")
            && all(file, 1, 121, |b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-')
            })
            && all(line, 1, 6, |b| b.is_ascii_digit())
    }

    /// A function name: `push`, `Module.run`, `?`.
    pub fn function(s: &str) -> bool {
        all(s, 1, 64, |b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'<' | b'>' | b'?' | b'-')
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn listed(names: &[&str]) -> BTreeMap<String, Listed> {
        (names.iter())
            .map(|n| {
                let mut classes = BTreeMap::new();
                classes.insert("push_failed".to_string(), Class::Plugin);
                classes.insert("offline".to_string(), Class::Network);
                let l = Listed {
                    version: "1.2.0".into(),
                    classes,
                };
                ((*n).to_string(), l)
            })
            .collect()
    }

    fn on() -> Reports {
        let r = Reports::default();
        r.set_on(true, NOW);
        r
    }

    #[test]
    fn only_a_true_setting_turns_reports_on() {
        let mut values = BTreeMap::new();
        assert!(!on_in(&values));
        values.insert(SETTING.to_string(), serde_json::Value::Null);
        assert!(!on_in(&values));
        values.insert(SETTING.to_string(), serde_json::Value::Bool(false));
        assert!(!on_in(&values));
        values.insert(SETTING.to_string(), serde_json::Value::Bool(true));
        assert!(on_in(&values));
    }

    #[test]
    fn only_registry_plugins_with_an_index_tier_are_reportable() {
        assert!(reportable(Origin::Registry, "official"));
        assert!(reportable(Origin::Registry, "verified"));
        assert!(reportable(Origin::Registry, "community"));
        // A path or private install has no tier from the index.
        assert!(!reportable(Origin::Registry, "unverified"));
        // Dev folders, forks and agent-written plugins.
        for tier in ["official", "community", "unverified"] {
            assert!(!reportable(Origin::Dev, tier));
        }
    }

    #[test]
    fn the_code_is_read_after_the_place_and_is_the_authors_when_missing() {
        assert_eq!(
            code_of("src/init.luau:12: git/push_failed: no remote"),
            "git/push_failed"
        );
        assert_eq!(
            code_of("h7/bad_argument: Tasks:Delay: ms"),
            "h7/bad_argument"
        );
        assert_eq!(
            code_of("src/init.luau:3: attempt to index nil"),
            "h7/plugin_error"
        );
        assert_eq!(code_of("C:\\Users\\me\\x.luau:3: oops"), "h7/plugin_error");
    }

    #[test]
    fn frames_keep_plugin_files_lines_and_names_only() {
        let text = "src/init.luau:12: git/push_failed: token ghp_abc in /home/me/repo\n\
                    stack traceback:\n\
                    src/init.luau:12 function push\n\
                    \tsrc/remote.luau:40: in function 'send'\n\
                    \t/home/me/.h7/plugins/git/src/x.luau:3: in local 'leak'\n\
                    \t../../etc/y.luau:1: in function 'climb'\n\
                    \th7.tasks:7: in function <h7.tasks:1>\n\
                    \tsrc/init.luau:80: in main chunk";
        assert_eq!(
            frames_of(text),
            [
                ("src/init.luau:12".to_string(), "?".to_string()),
                ("src/init.luau:12".to_string(), "push".to_string()),
                ("src/remote.luau:40".to_string(), "send".to_string()),
                ("src/init.luau:80".to_string(), "?".to_string()),
            ]
        );
    }

    #[test]
    fn a_batch_from_a_fixture_book() {
        let r = on();
        r.loaded("git", "1.2.0", true);
        for _ in 0..2 {
            r.error(
                "git",
                "src/init.luau:12: git/push_failed: it failed\nstack traceback:\nsrc/init.luau:12 function push",
            );
        }
        r.error("git", "src/init.luau:20: attempt to call a nil value");
        r.error("git", "src/init.luau:30: git/offline: no network");
        r.error("git", "h7/actor_cold: held");
        r.refused("git", "exec:run");
        for i in 0..24 {
            r.health("git", i == 0);
        }
        r.hook("git", "tool.check", false);
        r.hook("git", "tool.check", true);
        r.hook("git", "tool.check", true);

        let early = r.take(NOW + 1000, "0.6.0", "linux", &listed(&["git"]));
        assert!(early.plugins.is_empty());
        assert_eq!(early.next_ms, Some(NOW + DAY_MS));

        let batch = r.take(NOW + DAY_MS, "0.6.0", "linux", &listed(&["git"]));
        let count = |key: &str, count: u64| ReportCount {
            key: key.into(),
            count,
        };
        assert_eq!(
            batch,
            ReportBatch {
                h7: "0.6.0".into(),
                os: "linux".into(),
                next_ms: Some(NOW + 2 * DAY_MS),
                plugins: vec![PluginReport {
                    name: "git".into(),
                    version: "1.2.0".into(),
                    author: vec![count("git/push_failed", 2), count("h7/plugin_error", 1)],
                    h7: vec![count("h7/actor_cold", 1)],
                    frames: vec![
                        ReportFrame {
                            at: "src/init.luau:12".into(),
                            name: "?".into(),
                            count: 2,
                        },
                        ReportFrame {
                            at: "src/init.luau:12".into(),
                            name: "push".into(),
                            count: 2,
                        },
                        ReportFrame {
                            at: "src/init.luau:20".into(),
                            name: "?".into(),
                            count: 1,
                        },
                        ReportFrame {
                            at: "src/init.luau:30".into(),
                            name: "?".into(),
                            count: 1,
                        },
                    ],
                    refusals: vec![count("exec:run", 1)],
                    health_runs: 24,
                    health_errors: 1,
                    hooks: vec![ReportHook {
                        point: "tool.check".into(),
                        faults: 1,
                        timeouts: 2,
                    }],
                }],
            }
        );
        // A new day starts empty.
        let next = r.take(NOW + 2 * DAY_MS, "0.6.0", "linux", &listed(&["git"]));
        assert!(next.plugins.is_empty());
    }

    #[test]
    fn dev_forked_and_agent_written_plugins_never_appear() {
        let r = on();
        // A dev folder and an agent-written plugin load as dev: not reportable.
        r.loaded("mine", "0.1.0", reportable(Origin::Dev, "unverified"));
        r.loaded("helper", "0.1.0", reportable(Origin::Dev, "unverified"));
        // A fork of git runs from a dev folder under git's name.
        r.loaded("git", "1.2.0", reportable(Origin::Dev, "official"));
        for p in ["mine", "helper", "git"] {
            r.error(p, "src/init.luau:1: boom");
            r.refused(p, "exec:run");
            r.hook(p, "tool.check", false);
            r.health(p, true);
        }
        let all = listed(&["mine", "helper", "git"]);
        let batch = r.take(NOW + DAY_MS, "0.6.0", "linux", &all);
        assert!(batch.plugins.is_empty(), "{batch:?}");
        // Counted while registry, then not listed when the batch is built.
        r.loaded("git", "1.2.0", true);
        r.error("git", "src/init.luau:1: boom");
        let batch = r.take(NOW + 2 * DAY_MS, "0.6.0", "linux", &listed(&[]));
        assert!(batch.plugins.is_empty(), "{batch:?}");
    }

    #[test]
    fn nothing_is_built_while_the_setting_is_off() {
        let r = Reports::default();
        r.loaded("git", "1.2.0", true);
        r.error("git", "src/init.luau:1: boom");
        let off = r.take(NOW + 5 * DAY_MS, "0.6.0", "linux", &listed(&["git"]));
        assert!(off.plugins.is_empty());
        assert_eq!(off.next_ms, None);
        // On, counted, then off: the counts go.
        r.set_on(true, NOW);
        r.error("git", "src/init.luau:1: boom");
        r.set_on(false, NOW + 10);
        r.set_on(true, NOW + 20);
        let batch = r.take(NOW + 20 + DAY_MS, "0.6.0", "linux", &listed(&["git"]));
        assert!(batch.plugins.is_empty(), "{batch:?}");
    }

    #[test]
    fn a_batch_keeps_to_the_collectors_limits() {
        let r = on();
        r.loaded("git", "1.2.0", true);
        for i in 0..100 {
            r.error("git", &format!("src/f{i}.luau:{i}: git/code_{i}: x"));
            r.refused("git", &format!("tool{i}:x"));
            r.hook("git", &format!("point.p{i}"), false);
        }
        let mut classes = BTreeMap::new();
        for i in 0..100 {
            classes.insert(format!("code_{i}"), Class::Plugin);
        }
        let mut l = BTreeMap::new();
        l.insert(
            "git".to_string(),
            Listed {
                version: "1.2.0".into(),
                classes,
            },
        );
        let batch = r.take(NOW + DAY_MS, "0.6.0", "linux", &l);
        let p = &batch.plugins[0];
        assert_eq!(p.author.len(), MAX_CODES);
        assert_eq!(p.frames.len(), MAX_FRAMES);
        assert_eq!(p.refusals.len(), MAX_TOOLS);
        assert_eq!(p.hooks.len(), MAX_HOOKS);
    }

    /// A small xorshift, so the property test needs no crate and repeats.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
            from[usize::try_from(self.next() % from.len() as u64).unwrap()]
        }
    }

    /// Every string a batch holds.
    fn strings(b: &ReportBatch) -> Vec<String> {
        let mut out = vec![b.h7.clone(), b.os.clone()];
        for p in &b.plugins {
            out.push(p.name.clone());
            out.push(p.version.clone());
            out.extend((p.author.iter().chain(&p.h7).chain(&p.refusals)).map(|r| r.key.clone()));
            out.extend(p.frames.iter().flat_map(|f| [f.at.clone(), f.name.clone()]));
            out.extend(p.hooks.iter().map(|h| h.point.clone()));
        }
        out
    }

    #[test]
    fn no_message_path_setting_value_or_thread_id_reaches_a_batch() {
        // What a fault's message may hold that must never be sent.
        let secrets = [
            "SECRETWORD",
            "/home/alice/work",
            "C:\\Users\\alice",
            "thread/01JABCDEF",
            "h7://you/laptop/thread/9",
            "Hunter2Value",
        ];
        let pieces = [
            "src/init.luau:12: ",
            "git/push_failed: ",
            "h7/bad_argument: ",
            "\nstack traceback:\n",
            "src/remote.luau:4 function Hunter2Value\n",
            "\t/home/alice/work/src/x.luau:3: in function 'SECRETWORD'\n",
            "in function 'Hunter2Value'\n",
            "../thread/01JABCDEF.luau:2: in local 'SECRETWORD'\n",
            "/home/alice/work/x.luau:9: ",
            "C:\\Users\\alice\\x.luau:9: ",
            ": ",
            " ",
            "'",
            "\"",
            "<",
            ">",
            ":9",
            "SECRETWORD",
            "/home/alice/work",
            "C:\\Users\\alice",
            "thread/01JABCDEF",
            "h7://you/laptop/thread/9",
            "Hunter2Value",
        ];
        let tools = ["exec:run", "git:write", "net:request"];
        let points = ["tool.check", "turn.on_stop"];
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for round in 0..300 {
            let r = on();
            r.loaded("git", "1.2.0", true);
            for _ in 0..8 {
                let n = 1 + rng.next() % 12;
                let mut text: String = (0..n).map(|_| rng.pick(&pieces)).collect();
                // Luau adds the real traceback last.
                text.push_str("\nstack traceback:\nsrc/init.luau:5 function run\n\tsrc/a.luau:7: in local 'go'");
                r.error("git", &text);
                r.refused("git", rng.pick(&tools));
                r.hook("git", rng.pick(&points), rng.next() % 2 == 0);
            }
            let batch = r.take(NOW + DAY_MS, "0.6.0", "linux", &listed(&["git"]));
            assert!(!batch.plugins.is_empty());
            for s in strings(&batch) {
                for bad in secrets {
                    assert!(!s.contains(bad), "round {round}: {s:?} holds {bad:?}");
                }
                assert!(
                    !s.contains(' ') && !s.contains('\\'),
                    "round {round}: {s:?}"
                );
            }
        }
    }
}
