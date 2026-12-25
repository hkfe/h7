//! Problems: what a plugin tells the user went wrong, by code.
//!
//! `ctx.problem(code, vars?)` shows a problem and records it;
//! `h7.fail(code, vars?)` does the same, then raises it as an error value
//! (`err.code`). A code is the plugin's own, `<plugin>/<code>`. Its
//! manifest's `[errors.<code>]` gives the level, the message and the help,
//! with `{name}` filled from `vars`. A code the manifest does not declare
//! is still shown (as a warning, with `vars.message` or the code), and in
//! a development build or for a folder's plugin also raises
//! `h7/undeclared_code`, so its author adds it.
//!
//! Problems share one rate limit per plugin: at most [`SHOWN`] are shown
//! in [`WINDOW`]; the rest are only recorded. The last [`KEPT`] of each
//! plugin are kept for its health page.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant, SystemTime};

use h7_protocol::Level;

/// Problems shown per plugin in [`WINDOW`].
pub const SHOWN: usize = 5;
pub const WINDOW: Duration = Duration::from_secs(10);
/// Problems kept per plugin.
pub const KEPT: usize = 50;

/// A problem a plugin raised.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// `<plugin>/<code>`.
    pub code: String,
    pub level: Level,
    pub message: String,
    pub help: Option<String>,
    /// Its manifest declares it.
    pub declared: bool,
    /// It was shown (not held back by the rate limit).
    pub shown: bool,
    pub at: SystemTime,
}

#[derive(Default)]
pub(crate) struct Book {
    kept: BTreeMap<String, VecDeque<Problem>>,
    shown: BTreeMap<String, VecDeque<Instant>>,
    /// Undeclared codes already said, by plugin: said once each.
    undeclared: BTreeMap<String, Vec<String>>,
    /// What the last `h7.fail` raised, by plugin: shown already, so the
    /// error it becomes is not shown again.
    failing: BTreeMap<String, String>,
}

/// Undeclared codes remembered per plugin.
const UNDECLARED_KEPT: usize = 64;

impl Book {
    /// Whether `plugin` may show one more problem now; counts it if so.
    pub fn admit(&mut self, plugin: &str, now: Instant) -> bool {
        let times = self.shown.entry(plugin.to_string()).or_default();
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= WINDOW)
        {
            times.pop_front();
        }
        if times.len() >= SHOWN {
            return false;
        }
        times.push_back(now);
        true
    }

    pub fn record(&mut self, plugin: &str, problem: Problem) {
        let kept = self.kept.entry(plugin.to_string()).or_default();
        if kept.len() >= KEPT {
            kept.pop_front();
        }
        kept.push_back(problem);
    }

    /// Whether `code` is said undeclared for the first time.
    pub fn first_undeclared(&mut self, plugin: &str, code: &str) -> bool {
        let said = self.undeclared.entry(plugin.to_string()).or_default();
        if said.iter().any(|c| c == code) || said.len() >= UNDECLARED_KEPT {
            return false;
        }
        said.push(code.to_string());
        true
    }

    /// Whether `error`, the error a call of `plugin` ended with, is the
    /// problem its last `h7.fail` raised (and showed already).
    pub fn was_failing(&mut self, plugin: &str, error: &str) -> bool {
        self.failing
            .remove(plugin)
            .is_some_and(|text| error.contains(&text))
    }

    pub fn recent(&self, plugin: &str) -> Vec<Problem> {
        (self.kept.get(plugin))
            .map(|kept| kept.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// The protocol's level for a manifest's.
pub(crate) fn level(level: h7_manifest::Level) -> Level {
    match level {
        h7_manifest::Level::Info => Level::Info,
        h7_manifest::Level::Warn => Level::Warn,
        h7_manifest::Level::Error => Level::Error,
    }
}

/// How a problem shows: `<code>: <message>`, then its help.
pub(crate) fn text(problem: &Problem) -> String {
    match &problem.help {
        Some(help) if !help.is_empty() => {
            format!("{}: {} {}", problem.code, problem.message, help)
        }
        _ => format!("{}: {}", problem.code, problem.message),
    }
}

/// Raises problem `code` of plugin `id`: shows it (within the rate limit)
/// and records it. Returns it as an error value, as `h7.error` makes one.
/// `failing`: for `h7.fail`, which raises it next.
pub(crate) fn raise(
    lua: &mlua::Lua,
    registry: &std::cell::RefCell<crate::Registry>,
    id: &crate::PluginId,
    code: &str,
    vars: Option<mlua::Table>,
    failing: bool,
) -> mlua::Result<mlua::Table> {
    let mut error = crate::error::plugin_h7error(lua, &id.name, code, vars)?;
    let own = error.code[id.name.len() + 1..].to_string();
    let empty = serde_json::Map::new();
    let vars = match error.details.as_deref() {
        Some(serde_json::Value::Object(map)) => map,
        _ => &empty,
    };
    let mut r = registry.borrow_mut();
    let manifest = r.settings.plugins.get(&id.name).map(|(m, _)| m.clone());
    let doc = manifest.as_ref().and_then(|m| m.errors.get(&own));
    let problem = Problem {
        code: error.code.clone(),
        level: doc.map_or(Level::Warn, |d| level(d.level)),
        message: match doc {
            // The plugin's own words for this time win over the catalog's.
            Some(d)
                if !matches!(vars.get("message"), Some(serde_json::Value::String(_)))
                    && !d.message.is_empty() =>
            {
                crate::error::fill(&d.message, vars)
            }
            _ => error.message.clone(),
        },
        help: doc
            .filter(|d| !d.help.is_empty())
            .map(|d| crate::error::fill(&d.help, vars)),
        declared: doc.is_some(),
        shown: r.problems.admit(&id.name, Instant::now()),
        at: SystemTime::now(),
    };
    error.message = problem.message.clone();
    if problem.shown {
        r.show(crate::UiPiece::Notice {
            text: text(&problem),
            level: problem.level,
        });
    }
    // A plugin with a manifest declares its codes; one it forgot is said
    // while it is being written.
    let developing = cfg!(debug_assertions)
        || matches!(id.origin, crate::Origin::Folder(_) | crate::Origin::Dev(_));
    if manifest.is_some()
        && doc.is_none()
        && developing
        && r.problems.first_undeclared(&id.name, &own)
        && r.problems.admit(&id.name, Instant::now())
    {
        r.show(crate::UiPiece::Notice {
            text: format!(
                "h7/undeclared_code: {} raised {}, which its plugin.toml does not declare (add [errors.{own}])",
                id.label(),
                problem.code
            ),
            level: Level::Warn,
        });
    }
    if failing {
        let shown = format!("{}: {}", problem.code, problem.message);
        r.problems.failing.insert(id.name.clone(), shown);
    }
    r.problems.record(&id.name, problem);
    drop(r);
    error.to_lua(lua)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_limit_is_per_plugin_and_frees_up() {
        let mut book = Book::default();
        let start = Instant::now();
        for _ in 0..SHOWN {
            assert!(book.admit("a", start));
        }
        assert!(!book.admit("a", start));
        assert!(book.admit("b", start));
        assert!(book.admit("a", start + WINDOW));
    }

    #[test]
    fn only_the_last_are_kept() {
        let mut book = Book::default();
        for n in 0..KEPT + 3 {
            book.record(
                "a",
                Problem {
                    code: format!("a/n{n}"),
                    level: Level::Warn,
                    message: String::new(),
                    help: None,
                    declared: true,
                    shown: true,
                    at: SystemTime::now(),
                },
            );
        }
        let recent = book.recent("a");
        assert_eq!(recent.len(), KEPT);
        assert_eq!(recent[0].code, "a/n3");
        assert!(book.recent("b").is_empty());
    }
}
