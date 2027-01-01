#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint (plugin API v3 spec 15, 16.5; plan V1.20): the default plugins
//! use only `stable` API, so H7's own features prove it. A default plugin
//! (`default = true` in `plugins/registry.toml`) fails when its Luau calls
//! a `proposed` method, or an `internal` one whose `internal_for` does not
//! name it. The levels come from the schema.
//!
//! A call is seen through a service held in a local
//! (`local Threads = h7:GetService("Threads")`, then `Threads:Fork(..)`)
//! or straight off `h7:GetService("Threads")`. Known limits: a service
//! handed to another module or stored in a table field is not followed,
//! and events and hook points are not checked.

use crate::support;

use std::collections::BTreeMap;
use std::path::Path;

use h7_services_gen::model::Level;
use h7_services_gen::{ir, load};
use heck::ToUpperCamelCase;
use regex::Regex;
use support::repo_root;

/// A call that is not `stable`: its `<key>.<call>`, its level and the
/// plugins an `internal` one is for.
struct Gated {
    method: String,
    level: Level,
    internal_for: Vec<String>,
}

/// The calls that are not `stable`, by (service name, Luau method name).
type Calls = BTreeMap<(String, String), Gated>;

/// The calls of this repository's schema that are not `stable`.
fn schema_calls() -> Calls {
    let dir = repo_root().join("server/services/schema");
    let files = load::load_dir(&dir).unwrap_or_else(|e| panic!("{e}"));
    let ir = ir::lower(&files).unwrap_or_else(|d| panic!("{d:?}"));
    let mut out = Calls::new();
    for s in &ir.services {
        for c in &s.calls {
            if c.stability.level == Level::Stable {
                continue;
            }
            out.insert(
                (s.name.clone(), c.name.to_upper_camel_case()),
                Gated {
                    method: format!("{}.{}", s.key, c.name),
                    level: c.stability.level,
                    internal_for: c.stability.internal_for.clone(),
                },
            );
        }
    }
    out
}

/// The plugins `plugins/registry.toml` marks `default = true`, sorted.
fn default_plugins(plugins: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(plugins.join("registry.toml")).unwrap();
    let registry: toml::Table = toml::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
    let mut out: Vec<String> = registry
        .get("plugins")
        .and_then(|p| p.as_table())
        .map(|t| {
            t.iter()
                .filter(|(_, e)| e.get("default").and_then(|d| d.as_bool()) == Some(true))
                .map(|(name, _)| name.clone())
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// `text` with every Luau comment turned into spaces, and with `strings`
/// the inside of every string too. Byte offsets and line breaks stay, so
/// the two forms line up.
fn blanked(text: &str, strings: bool) -> String {
    let c: Vec<char> = text.chars().collect();
    let n = c.len();
    let at = |j: usize| c.get(j).copied().unwrap_or('\0');
    // The end (exclusive) of a long bracket `[==[ .. ]==]` that opens at
    // `i`, or None when `i` opens none.
    let long_end = |i: usize| -> Option<usize> {
        if at(i) != '[' {
            return None;
        }
        let mut j = i + 1;
        while at(j) == '=' {
            j += 1;
        }
        if at(j) != '[' {
            return None;
        }
        let close: Vec<char> = format!("]{}]", "=".repeat(j - i - 1)).chars().collect();
        let end = (j + 1..n)
            .find(|&k| c[k..].starts_with(&close))
            .map_or(n, |k| k + close.len());
        Some(end)
    };
    let mut out = String::with_capacity(text.len());
    let blank = |out: &mut String, from: usize, to: usize| {
        for &ch in &c[from.min(n)..to.min(n)] {
            if ch == '\n' {
                out.push('\n');
            } else {
                out.push_str(&" ".repeat(ch.len_utf8()));
            }
        }
    };
    let keep = |out: &mut String, from: usize, to: usize| out.extend(&c[from..to.min(n)]);
    let mut i = 0;
    while i < n {
        let ch = c[i];
        if ch == '-' && at(i + 1) == '-' {
            let end =
                long_end(i + 2).unwrap_or_else(|| (i..n).find(|&k| c[k] == '\n').unwrap_or(n));
            blank(&mut out, i, end);
            i = end;
            continue;
        }
        // A string: its quotes or brackets stay, its inside is kept or
        // blanked. One not closed runs to the end of its line (a quote) or
        // of the text (a long bracket).
        let (open, body_end, end) = if let Some(end) = long_end(i) {
            let mut j = i + 1;
            while at(j) == '=' {
                j += 1;
            }
            let level = j - i - 1;
            let closed = end >= j + 1 + level + 2 && at(end - 1) == ']';
            (j + 1, if closed { end - level - 2 } else { end }, end)
        } else if ch == '"' || ch == '\'' {
            let mut k = i + 1;
            while k < n && c[k] != ch && c[k] != '\n' {
                k += if c[k] == '\\' { 2 } else { 1 };
            }
            let k = k.min(n);
            let end = if k < n && c[k] == ch { k + 1 } else { k };
            (i + 1, k, end)
        } else {
            out.push(ch);
            i += 1;
            continue;
        };
        keep(&mut out, i, open);
        if strings {
            blank(&mut out, open, body_end);
        } else {
            keep(&mut out, open, body_end);
        }
        keep(&mut out, body_end, end);
        i = end;
    }
    out
}

/// Each service method `text` calls, as (line, service name, method).
fn uses(text: &str) -> Vec<(usize, String, String)> {
    let code = blanked(text, false);
    let bare = blanked(text, true);
    // A match that starts inside a string is not code.
    let in_code = |at: usize| bare.as_bytes()[at] == code.as_bytes()[at];
    let bind = Regex::new(
        r#"\blocal\s+([A-Za-z_]\w*)\s*=\s*h7\s*:\s*GetService\s*\(\s*["']([A-Za-z_]\w*)["']\s*\)"#,
    )
    .unwrap();
    let direct = Regex::new(
        r#"\bh7\s*:\s*GetService\s*\(\s*["']([A-Za-z_]\w*)["']\s*\)\s*[:.]\s*([A-Z]\w*)\s*\("#,
    )
    .unwrap();
    let call = Regex::new(r"\b([A-Za-z_]\w*)\s*[:.]\s*([A-Z]\w*)\s*\(").unwrap();
    let start = |c: &regex::Captures| c.get(0).unwrap().start();
    let locals: BTreeMap<String, String> = bind
        .captures_iter(&code)
        .filter(|c| in_code(start(c)))
        .map(|c| (c[1].to_string(), c[2].to_string()))
        .collect();
    let line = |at: usize| code[..at].matches('\n').count() + 1;
    let mut out = Vec::new();
    for c in direct.captures_iter(&code).filter(|c| in_code(start(c))) {
        out.push((line(start(&c)), c[1].to_string(), c[2].to_string()));
    }
    for c in call.captures_iter(&code).filter(|c| in_code(start(c))) {
        if let Some(service) = locals.get(&c[1]) {
            out.push((line(start(&c)), service.clone(), c[2].to_string()));
        }
    }
    out.sort();
    out
}

/// What `plugin`'s Luau `text` does wrong: (line, message) for each call
/// above `stable` that it may not make.
fn problems(plugin: &str, text: &str, calls: &Calls) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (line, service, method) in uses(text) {
        let Some(g) = calls.get(&(service.clone(), method.clone())) else {
            continue;
        };
        let why = match g.level {
            Level::Stable => continue,
            Level::Proposed => "is proposed: dev plugins only".to_string(),
            Level::Internal if g.internal_for.iter().any(|p| p == plugin) => continue,
            Level::Internal => format!("is internal, for {} only", g.internal_for.join(", ")),
        };
        out.push((line, format!("{service}:{method} ({}) {why}", g.method)));
    }
    out
}

#[test]
fn default_plugins_use_only_stable_api() {
    let plugins = repo_root().join("plugins");
    let defaults = default_plugins(&plugins);
    assert!(
        !defaults.is_empty(),
        "plugins/registry.toml marks no default plugin"
    );
    let calls = schema_calls();
    let mut wrong = String::new();
    for name in defaults {
        let dir = plugins.join(&name);
        assert!(dir.is_dir(), "default plugin {name} has no folder");
        let walk = walkdir::WalkDir::new(&dir)
            .into_iter()
            .filter_entry(|e| !matches!(e.file_name().to_str(), Some("tests" | "node_modules")));
        for entry in walk {
            let path = entry.unwrap().into_path();
            if path.extension().is_none_or(|x| x != "luau") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (line, message) in problems(&name, &text, &calls) {
                wrong.push_str(&format!("{}:{line}: {message}\n", path.display()));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "a default plugin uses API that is not stable (plugin API v3 spec 16.5); \
         make the call stable, or list the plugin in its internal_for:\n{wrong}"
    );
}

fn fixture_calls() -> Calls {
    let mut calls = Calls::new();
    let mut gate = |service: &str, method: &str, key: &str, level: Level, internal_for: &[&str]| {
        calls.insert(
            (service.to_string(), method.to_string()),
            Gated {
                method: key.to_string(),
                level,
                internal_for: internal_for.iter().map(|p| p.to_string()).collect(),
            },
        );
    };
    gate("Threads", "Fork", "threads.fork", Level::Proposed, &[]);
    gate(
        "Threads",
        "Rename",
        "threads.rename",
        Level::Internal,
        &["chats"],
    );
    calls
}

/// (what, the plugin, its Luau, the lines the check reports).
type LevelCase = (&'static str, &'static str, &'static str, &'static [usize]);

const SERVICE: &str = "local Threads = h7:GetService(\"Threads\")\n";

const CASES: &[LevelCase] = &[
    (
        "a proposed call fails",
        "autotitle",
        "local Threads = h7:GetService(\"Threads\")\nlocal t = Threads:Fork(id):Await()\n",
        &[2],
    ),
    (
        "an internal call fails for another plugin",
        "autotitle",
        "local Threads = h7:GetService(\"Threads\")\nThreads:Rename(id, \"x\")\n",
        &[2],
    ),
    (
        "an internal call passes for a plugin it names",
        "chats",
        "local Threads = h7:GetService(\"Threads\")\nThreads:Rename(id, \"x\")\n",
        &[],
    ),
    (
        "a stable call passes",
        "autotitle",
        "local Threads = h7:GetService(\"Threads\")\nThreads:List(nil):Await()\n",
        &[],
    ),
    (
        "a call straight off GetService is seen",
        "autotitle",
        "local t = h7:GetService(\"Threads\"):Fork(id)\n",
        &[1],
    ),
    (
        "comments are not read; strings are not calls",
        "autotitle",
        "local Threads = h7:GetService(\"Threads\")\n-- Threads:Fork(id)\n--[[ Threads:Fork(id)\n]]\nlocal s = \"Threads:Fork(id)\"\nlocal l = [[Threads:Fork(id)]]\n",
        &[],
    ),
    (
        "another local with a method of that name is not the service",
        "autotitle",
        "local Other = require(script.other)\nOther:Fork(id)\n",
        &[],
    ),
];

#[test]
fn the_check_sees_calls_above_stable() {
    let calls = fixture_calls();
    let mut wrong = String::new();
    for (what, plugin, text, want) in CASES {
        let got: Vec<usize> = problems(plugin, text, &calls)
            .iter()
            .map(|(l, _)| *l)
            .collect();
        if got != *want {
            wrong.push_str(&format!("{what}: want {want:?}, got {got:?}\n"));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
    // The service local is what ties a method to its service.
    let dotted = problems("autotitle", &format!("{SERVICE}Threads.Fork(id)\n"), &calls);
    assert_eq!(dotted.len(), 1, "{dotted:?}");
}

#[test]
fn the_levels_come_from_the_schema() {
    // Every gated call names a service and a call the schema has, and an
    // internal one names its plugins (the generator refuses one without).
    for ((service, method), g) in schema_calls() {
        assert!(!service.is_empty() && !method.is_empty(), "{}", g.method);
        assert!(
            g.level != Level::Internal || !g.internal_for.is_empty(),
            "{} is internal for no plugin",
            g.method
        );
    }
    // The default plugins are read from the registry.
    let defaults = default_plugins(&repo_root().join("plugins"));
    assert!(defaults.iter().any(|p| p == "approvals"), "{defaults:?}");
}
