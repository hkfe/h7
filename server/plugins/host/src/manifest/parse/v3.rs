//! Schemas 3 and 4, for plugin system v2: `[services]` instead of
//! permissions, `[load] on` triggers, actions under `[keys]`, `[tools]`,
//! named stores and an exports version. Read strictly.
//!
//! Schema 4 is plugin API 3 (contract spec 7.7): every service is a
//! schema service, at a range its schema version meets. Schema 3 is
//! plugin API 2, which also took 0.5 services and ranges; it is read so
//! that `plugin check` and `plugin migrate` can say what to change, and
//! the host refuses it.

use std::collections::BTreeMap;

use h7_errors::{Class, ErrorDecl, Fixer, Link, Retry, Severity, Show, Word, codes};
use h7_services_api::registry;
use h7_services_api::rt::{ParamKind, ServiceGrant};
use toml::{Table, Value};

use super::ck::{Ck, path_of};
use super::names::{command_name, device_name, program_name, relative_glob, setting_key};
use super::services::{self, Param};
use super::v2::{QUOTA_DEFAULT, QUOTA_MAX, commands, errors, header, relations, settings};
use super::{blank, check_name};
use crate::manifest::hosts::{normalize_host, parse_size};
use crate::manifest::problem::{ErrorDoc, valid_local_code};
use crate::manifest::{
    ContextDecl, Exports, HookDecl, KeyDecl, Manifest, Runs, ScheduleDecl, Service, Storage, Store,
    StoreType, ToolDecl,
};

const TOP: &[&str] = &[
    "schema",
    "runs",
    "name",
    "version",
    "description",
    "authors",
    "license",
    "repository",
    "keywords",
    "categories",
    "changelog",
    "default",
    "h7",
    "dependencies",
    "conflicts",
    "services",
    "load",
    "commands",
    "keys",
    "tools",
    "hooks",
    "schedule",
    "context",
    "provides",
    "uses",
    "settings",
    "errors",
    "exports",
    "storage",
];

/// Schema-2 tables that schema 3 replaced, and what replaced them.
const REPLACED: &[(&str, &str)] = &[
    (
        "permissions",
        "schema 3 declares [services] instead of [permissions]",
    ),
    (
        "events",
        "schema 3 has no [events]; share values and functions through [exports]",
    ),
];

/// Top-level keys kept for features this H7 does not have (plugin API v3
/// spec 18.3). A manifest that uses one is refused, so the name stays
/// free and no plugin ships a key that does nothing.
const RESERVED_KEYS: &[&str] = &["triggers", "shell_hooks", "mcp_servers", "import", "bridge"];

/// Schema-2 keys inside a table that schema 3 dropped, and what to write
/// instead: (table, key, hint).
const REPLACED_KEYS: &[(&str, &str, &str)] = &[
    (
        "h7",
        "api",
        "schema 3 has no [h7] api: each service has its own range under [services]",
    ),
    (
        "load",
        "lazy",
        "schema 3 has no [load] lazy: a plugin is lazy unless eager = true, and loads on the triggers in on = [...]",
    ),
    (
        "load",
        "events",
        "schema 3 has no [load] events: list triggers in on = [...], such as \"event:Sessions.TurnEnded\"",
    ),
    (
        "load",
        "files",
        "schema 3 has no [load] files: list triggers in on = [...], such as \"file:Cargo.toml\"",
    ),
    (
        "storage",
        "files",
        "schema 3 has no [storage] files: declare fs = { version = \"^2.0\", write = [\"$data\"] } under [services]",
    ),
    (
        "storage",
        "log_quota",
        "schema 3 has no [storage] log_quota: Log keeps its own limit",
    ),
];

/// A VM needs a few MiB to start.
const MEMORY_MIN: u64 = 4 << 20;
const MEMORY_DEFAULT: u64 = 64 << 20;
const MEMORY_MAX: u64 = 256 << 20;
const TOOL_TIMEOUT_DEFAULT: u64 = 30_000;
const TOOL_TIMEOUT_MAX: u64 = 600_000;
/// The longest `model_doc`, as the tools service takes it.
const TOOL_DOC_MAX: usize = 4 * 1024;
/// The longest `confirm` text, as the tools service takes it.
const TOOL_CONFIRM_MAX: usize = 200;
const MAX_TOOLS: usize = 32;
/// The longest tool name Claude takes; H7 names a plugin's tools
/// `mcp__h7__<plugin>_<tool>`.
const TOOL_NAME_MAX: usize = 64;
const TOOL_PREFIX: &str = "mcp__h7__";
/// The largest tool input schema, in bytes as compact JSON (the hub's
/// `mcp::registry::MAX_SCHEMA`).
const TOOL_SCHEMA_MAX: usize = 16 * 1024;
/// The JSON Schema keywords a tool's input may use (`JsonSchema` in
/// `Tools.d.luau`).
const SCHEMA_KEYS: &[&str] = &[
    "type",
    "properties",
    "required",
    "items",
    "enum",
    "description",
    "default",
];
const JSON_TYPES: &[&str] = &[
    "object", "array", "string", "number", "integer", "boolean", "null",
];
/// The longest `why`, in characters.
const WHY_MAX: usize = 200;
/// A hook's `priority` runs from -100 to 100 (plugin API v3 8.3).
const PRIORITY_MAX: i64 = 100;
const MODES: &[&str] = &["global", "composer", "transcript", "surface"];
const TRIGGERS: &[&str] = &[
    "command", "key", "event", "file", "folder", "row", "tool", "schedule", "context",
];
/// Jobs one plugin may declare: the schedule service keeps at most 16
/// per plugin (plugin API v3 23.5).
const MAX_JOBS: usize = 16;

/// Whether `<service>.<event>` is an event of a 0.6 schema service, by
/// key and name with case and `_` ignored (`plugins.started`).
fn schema_event(service: &str, event: &str) -> bool {
    let fold = |s: &str| -> String {
        s.chars()
            .filter(|c| *c != '_')
            .flat_map(char::to_lowercase)
            .collect()
    };
    let (service, event) = (fold(service), fold(event));
    !event.is_empty()
        && h7_services_api::registry::EVENTS
            .iter()
            .any(|e| fold(e.service) == service && fold(e.event) == event)
}

/// The events of the schema service `service` (by key or name, case and
/// `_` ignored), from `registry::EVENTS`; empty for none.
fn schema_events(service: &str) -> Vec<&'static str> {
    let fold = |s: &str| -> String {
        s.chars()
            .filter(|c| *c != '_')
            .flat_map(char::to_lowercase)
            .collect()
    };
    let service = fold(service);
    (registry::EVENTS.iter())
        .filter(|e| fold(e.service) == service)
        .map(|e| e.event)
        .collect()
}

/// The kinds of transcript row (`RowKind` in `UI.d.luau`).
const ROW_KINDS: &[&str] = &["user", "assistant", "thinking", "tool", "notice", "custom"];
/// The kinds of tool (`ToolKind` in `Sessions.d.luau`): a `row:tool:`
/// trigger may name one.
const TOOL_KINDS: &[&str] = &[
    "run", "look", "edit", "create", "web", "agent", "plan", "mcp", "other",
];
const STORE_SCOPES: &[&str] = &["global", "folder", "thread"];
const STORE_TYPES: &[&str] = &["string", "number", "boolean", "any"];
/// Where Fs paths may point. Spec 9.2 allows `$home` only for Verified
/// plugins and above. The manifest does not know the tier, so that rule
/// is not checked here (deferred to where the tier is known).
const PATH_ROOTS: &[&str] = &["$workspace", "$data", "$home"];
/// The longest Fs path part, in bytes.
const PART_MAX: usize = 255;

/// Reads schema 3, or schema 4 (plugin API 3) when `api3`.
pub(super) fn v3(ck: &mut Ck<'_>, api3: bool) -> Option<Manifest> {
    let t = &ck.doc.table;
    let mut known = TOP.to_vec();
    known.extend(REPLACED.iter().map(|(k, _)| *k));
    known.extend(RESERVED_KEYS);
    ck.only(t, &[], &known);
    for (key, why) in REPLACED {
        if t.contains_key(*key) {
            ck.bad(path![*key], *why);
        }
    }
    for key in RESERVED_KEYS {
        if t.contains_key(*key) {
            ck.refuse(
                codes::MANIFEST_RESERVED,
                path![*key],
                format!("[{key}] is not in this H7: remove it; the name is kept for a later H7"),
            );
        }
    }
    let mut name = check_name(ck, false);
    // `x-` keys are free in [dependencies] and [conflicts], so a plugin
    // with such a name could never be depended on or conflicted with.
    if name.as_deref().is_some_and(|n| n.starts_with("x-")) {
        ck.bad(
            path!["name"],
            "a schema 3 name cannot start with x-: those keys are free and declare nothing",
        );
        name = None;
    }
    let mut m = blank(name.clone().unwrap_or_default());
    // The schema key selects the plugin API; no range does (contract spec
    // 7.5).
    m.schema = if api3 { 4 } else { 3 };
    let api = if api3 { "^3" } else { "^2" };
    m.h7.api = semver::VersionReq::parse(api).unwrap_or(semver::VersionReq::STAR);
    header(ck, t, &mut m);
    if let Some(v) = t.get("runs") {
        match v.as_str() {
            Some("home") => m.runs = Runs::Home,
            Some("with-thread") => {
                m.runs = Runs::WithThread;
                ck.warn(
                    codes::PLUGIN_RUNS_PARKED,
                    path!["runs"],
                    "runs = \"with-thread\" is not built yet: the plugin runs at home",
                );
            }
            _ => ck.bad(path!["runs"], "runs is \"home\" or \"with-thread\""),
        }
    }
    m.categories = ck.strings(t, &[], "categories", false).unwrap_or_default();
    if let Some(h7) = ck.table(t, &[], "h7") {
        let at = path!["h7"];
        only(ck, h7, "h7", &["min"], api3);
        m.h7.min = ck.version(h7, &at, "min");
    }
    relations(ck, t, &mut m, name.as_deref(), true);
    commands(ck, t, &mut m, true);
    keys(ck, t, &mut m);
    tools(ck, t, &mut m);
    hooks(ck, t, &mut m, api3);
    schedule(ck, t, &mut m, api3);
    context(ck, t, &mut m, api3);
    interfaces(ck, t, &mut m, api3);
    services_table(ck, t, &mut m, api3);
    provide_listed(ck, &m);
    load(ck, t, &mut m);
    let network = (m.services.get("net"))
        .and_then(|s| s.params.get("hosts"))
        .cloned()
        .unwrap_or_default();
    settings(ck, t, &mut m, &network, true);
    // Secret settings are kept by the Secrets service (spec 5.3).
    if !m.services.contains_key("secrets") {
        for s in m.settings.iter().filter(|s| s.secret) {
            ck.bad(
                path!["settings", s.key.as_str(), "secret"],
                format!(
                    "a secret setting needs the Secrets service: add secrets = \"{}\" to [services]",
                    range_for("secrets", api3)
                ),
            );
        }
    }
    if api3 {
        api3_errors(ck, t, &mut m);
    } else {
        errors(ck, t, &mut m, true);
    }
    exports(ck, t, &mut m);
    storage(ck, t, &mut m);
    name.map(|_| m)
}

/// [`Ck::only`] for a top-level table, naming what replaced a schema-2 key.
fn only(ck: &mut Ck<'_>, t: &Table, table: &str, allowed: &[&str], api3: bool) {
    let mut known = allowed.to_vec();
    for (in_table, key, hint) in REPLACED_KEYS {
        if *in_table == table {
            known.push(*key);
            if t.contains_key(*key) {
                // Schema 4 has no `fs`: its files service is `files`.
                let hint = if api3 && (table, *key) == ("storage", "files") {
                    format!(
                        "schema 4 has no [storage] files: declare files = {{ version = \"{}\", \
                         scopes = [\"write\"] }} under [services]",
                        range_for("files", true)
                    )
                } else {
                    hint.to_string()
                };
                ck.bad(path![table, *key], hint);
            }
        }
    }
    ck.only(t, &[table.to_string()], &known);
}

/// `[keys.<action>]`: an action with its default keys.
fn keys(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    let Some(keys) = ck.table(t, &[], "keys") else {
        return;
    };
    for (action, v) in keys {
        // `x-` keys are free and declare nothing.
        if action.starts_with("x-") {
            continue;
        }
        let p = path!["keys", action];
        if !command_name(action) {
            ck.bad(
                p.clone(),
                format!(
                    "{action:?} is not an action name: lowercase letters, digits, - and _ (the keys go in keys = [...])"
                ),
            );
        }
        let Some(k) = v.as_table() else {
            ck.bad(
                p,
                "an action is a table: [keys.<action>] keys = [\"ctrl+b\"], description = \"...\"",
            );
            continue;
        };
        ck.only(k, &p, &["description", "keys", "mode"]);
        let description = ck.required_string(k, &p, "description").unwrap_or_default();
        let bound = match ck.strings(k, &p, "keys", true) {
            Some(list) => list,
            None if !k.contains_key("keys") => {
                ck.bad(
                    path_of(&p, "keys"),
                    "an action needs its default keys: keys = [\"ctrl+b\"], or [] for none",
                );
                Vec::new()
            }
            None => Vec::new(),
        };
        if bound.iter().any(|b| b.trim().is_empty()) {
            ck.bad(path_of(&p, "keys"), "a key cannot be empty");
        }
        let mode = ck.string(k, &p, "mode").unwrap_or_else(|| "global".into());
        if !MODES.contains(&mode.as_str()) {
            ck.bad(
                path_of(&p, "mode"),
                format!("mode {mode:?} must be {}", MODES.join(", ")),
            );
        }
        if matches!(mode.as_str(), "composer" | "transcript") {
            ck.warn(
                codes::CHECK_MODE_RESERVED,
                path_of(&p, "mode"),
                format!(
                    "mode {mode:?} resolves as \"global\" in plugin API 2.0, so the key acts everywhere; \
                     use \"global\" until composer and transcript keys come"
                ),
            );
        }
        for key in &bound {
            if let Some(first) = crate::manifest::keys::reserved_first(key, &mode) {
                ck.warn(
                    codes::CHECK_KEY_RESERVED,
                    path_of(&p, "keys"),
                    format!("{key:?}: H7 keeps {first} in {mode} mode, so this key is never bound"),
                );
            }
        }
        m.keys.insert(
            action.clone(),
            KeyDecl {
                description,
                after_ms: None,
                keys: bound,
                mode: Some(mode),
            },
        );
    }
}

/// `[tools.<name>]`: the tools the plugin gives the agent.
fn tools(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    let Some(tools) = ck.table(t, &[], "tools") else {
        return;
    };
    // `x-` keys are free and declare nothing.
    let tools: Vec<_> = tools.iter().filter(|(k, _)| !k.starts_with("x-")).collect();
    if tools.len() > MAX_TOOLS {
        ck.bad(
            path!["tools"],
            format!("a plugin gives at most {MAX_TOOLS} tools"),
        );
    }
    for (tool, v) in tools {
        let p = path!["tools", tool];
        if !setting_key(tool) {
            ck.bad(
                p.clone(),
                format!("{tool:?} is not a tool name: lowercase letters, digits and _, starting with a letter"),
            );
        }
        let full = TOOL_PREFIX.len() + m.name.len() + 1 + tool.len();
        if full > TOOL_NAME_MAX {
            ck.bad(
                p.clone(),
                format!(
                    "the agent sees this tool as {TOOL_PREFIX}{}_{tool}, {full} characters; the limit is {TOOL_NAME_MAX}, so shorten the tool's name",
                    m.name
                ),
            );
        }
        let Some(d) = v.as_table() else {
            ck.bad(p, "a tool is a table: [tools.<name>] description = \"...\"");
            continue;
        };
        ck.only(
            d,
            &p,
            &[
                "description",
                "model_doc",
                "confirm",
                "read_only",
                "timeout_ms",
                "input",
            ],
        );
        let description = ck.required_string(d, &p, "description").unwrap_or_default();
        let model_doc = ck.string(d, &p, "model_doc");
        if model_doc.as_ref().is_some_and(|t| t.len() > TOOL_DOC_MAX) {
            ck.bad(
                path_of(&p, "model_doc"),
                format!("model_doc has at most {TOOL_DOC_MAX} bytes"),
            );
        }
        let confirm = ck.string(d, &p, "confirm");
        let read_only = ck.boolean(d, &p, "read_only").unwrap_or(false);
        let timeout_ms = match ck.integer(d, &p, "timeout_ms") {
            None => TOOL_TIMEOUT_DEFAULT,
            Some(n) => match u64::try_from(n) {
                Ok(n) if (1..=TOOL_TIMEOUT_MAX).contains(&n) => n,
                _ => {
                    ck.bad(
                        path_of(&p, "timeout_ms"),
                        format!("timeout_ms must be from 1 to {TOOL_TIMEOUT_MAX}"),
                    );
                    TOOL_TIMEOUT_DEFAULT
                }
            },
        };
        let input = match d.get("input").map(tool_input) {
            None => serde_json::json!({"type": "object"}),
            Some(Ok(input)) => input,
            Some(Err(e)) => {
                ck.bad(path_of(&p, "input"), e);
                serde_json::json!({"type": "object"})
            }
        };
        if let Some(e) = (confirm.as_deref()).and_then(|text| confirm_problem(text, &input)) {
            ck.bad(path_of(&p, "confirm"), e);
        }
        m.tools.insert(
            tool.clone(),
            ToolDecl {
                description,
                model_doc,
                confirm,
                read_only,
                timeout_ms,
                input,
            },
        );
    }
}

/// What is wrong with a tool's `confirm` text, if anything: it has at
/// most [`TOOL_CONFIRM_MAX`] bytes, and each `{field}` hole names a
/// property of the tool's `input`.
fn confirm_problem(text: &str, input: &serde_json::Value) -> Option<String> {
    if text.len() > TOOL_CONFIRM_MAX {
        return Some(format!("confirm has at most {TOOL_CONFIRM_MAX} bytes"));
    }
    let props = input
        .get("properties")
        .and_then(serde_json::Value::as_object);
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            return Some("confirm has a { with no }".into());
        };
        let hole = &after[..close];
        if !props.is_some_and(|p| p.contains_key(hole)) {
            return Some(format!(
                "confirm's {{{hole}}} names no field of the tool's input: add it under input properties"
            ));
        }
        rest = &after[close + 1..];
    }
    None
}

/// The `[services]` key of the hook scopes; a plugin never lists it.
const HOOKS_KEY: &str = "hooks";

/// `[hooks.<key>]`: a hook point the plugin uses, by its schema key
/// (`tool_check`), with `why`, `priority` and `fail` (plugin API v3 8.4).
/// Plugin API 3 only.
fn hooks(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest, api3: bool) {
    let Some(hooks) = ck.table(t, &[], "hooks") else {
        return;
    };
    if !api3 {
        ck.bad(
            path!["hooks"],
            "[hooks] is plugin API 3: write schema = 4 (h7-server plugin migrate rewrites it)",
        );
        return;
    }
    let keys: Vec<&str> = registry::HOOKS.iter().map(|h| h.key).collect();
    for (key, v) in hooks {
        // `x-` keys are free and declare nothing.
        if key.starts_with("x-") {
            continue;
        }
        let p = path!["hooks", key];
        let Some(point) = registry::hook(key) else {
            let hint = crate::manifest::did_you_mean(key, &keys)
                .map(|k| format!("; did you mean {k}?"))
                .unwrap_or_default();
            ck.bad(
                p,
                format!(
                    "{key:?} is not a hook point{hint}; the points are {}",
                    keys.join(", ")
                ),
            );
            continue;
        };
        let Some(d) = v.as_table() else {
            ck.bad(p, "a hook point is a table: [hooks.<point>] why = \"...\"");
            continue;
        };
        ck.only(d, &p, &["why", "priority", "fail"]);
        if !d.contains_key("why") {
            ck.bad(
                path_of(&p, "why"),
                format!("[hooks.{key}] needs why = \"...\": the reason shown at install"),
            );
        }
        let why = why(ck, d, &p, true).unwrap_or_default();
        let priority = match ck.integer(d, &p, "priority") {
            None => 0,
            Some(n) if (-PRIORITY_MAX..=PRIORITY_MAX).contains(&n) => {
                i32::try_from(n).unwrap_or_default()
            }
            Some(_) => {
                ck.bad(
                    path_of(&p, "priority"),
                    format!("priority is from -{PRIORITY_MAX} to {PRIORITY_MAX}"),
                );
                0
            }
        };
        let fail = ck.string(d, &p, "fail");
        if let Some(f) = &fail
            && !point.fail_choices.contains(&f.as_str())
        {
            ck.bad(
                path_of(&p, "fail"),
                format!(
                    "{} takes fail = {}, not {f:?}",
                    point.name,
                    point
                        .fail_choices
                        .iter()
                        .map(|c| format!("{c:?}"))
                        .collect::<Vec<_>>()
                        .join(" or ")
                ),
            );
        }
        m.hooks.insert(
            key.clone(),
            HookDecl {
                why,
                priority,
                fail,
            },
        );
    }
}

/// The `[services]` key of the schedule service; a plugin never lists it.
const SCHEDULE_KEY: &str = "schedule";

/// `[schedule.<name>]`: a job the plugin may set, with `why` (plugin API
/// v3 23.5). Declaring one grants `schedule:jobs`, and the job is a
/// trigger that wakes a lazy plugin. Plugin API 3 only.
fn schedule(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest, api3: bool) {
    let Some(jobs) = ck.table(t, &[], "schedule") else {
        return;
    };
    if !api3 {
        ck.bad(
            path!["schedule"],
            "[schedule] is plugin API 3: write schema = 4 (h7-server plugin migrate rewrites it)",
        );
        return;
    }
    // `x-` keys are free and declare nothing.
    let jobs: Vec<_> = jobs.iter().filter(|(k, _)| !k.starts_with("x-")).collect();
    if jobs.len() > MAX_JOBS {
        ck.bad(
            path!["schedule"],
            format!("a plugin declares at most {MAX_JOBS} jobs"),
        );
    }
    for (job, v) in jobs {
        let p = path!["schedule", job];
        if !setting_key(job) {
            ck.bad(
                p.clone(),
                format!("{job:?} is not a job name: lowercase letters, digits and _, starting with a letter"),
            );
        }
        let Some(d) = v.as_table() else {
            ck.bad(p, "a job is a table: [schedule.<name>] why = \"...\"");
            continue;
        };
        ck.only(d, &p, &["why"]);
        if !d.contains_key("why") {
            ck.bad(
                path_of(&p, "why"),
                format!("[schedule.{job}] needs why = \"...\": the reason shown at install"),
            );
        }
        let why = why(ck, d, &p, true).unwrap_or_default();
        m.schedule.insert(job.clone(), ScheduleDecl { why });
    }
}

/// The `[services]` key of the context service, and the scope a
/// `[context.<source>]` grants.
const CONTEXT_KEY: &str = "context";
const PROVIDE: &str = "provide";
/// Sources one plugin may declare.
const MAX_SOURCES: usize = 16;
/// The longest source `doc`, in characters.
const SOURCE_DOC_MAX: usize = 200;

/// `[context.<source>]`: a context source the plugin provides, with `doc`,
/// `model_doc` and `kinds` (plugin API v3 23.3). Declaring one grants
/// `context:provide`, and the source is a trigger that wakes a lazy
/// plugin. Kind `skill` is kept for later (18.1). Plugin API 3 only.
fn context(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest, api3: bool) {
    let Some(sources) = ck.table(t, &[], CONTEXT_KEY) else {
        return;
    };
    if !api3 {
        ck.bad(
            path![CONTEXT_KEY],
            "[context] is plugin API 3: write schema = 4 (h7-server plugin migrate rewrites it)",
        );
        return;
    }
    // `x-` keys are free and declare nothing.
    let sources: Vec<_> = (sources.iter())
        .filter(|(k, _)| !k.starts_with("x-"))
        .collect();
    if sources.len() > MAX_SOURCES {
        ck.bad(
            path![CONTEXT_KEY],
            format!("a plugin declares at most {MAX_SOURCES} context sources"),
        );
    }
    for (name, v) in sources {
        let p = path![CONTEXT_KEY, name];
        if !setting_key(name) {
            ck.bad(
                p.clone(),
                format!("{name:?} is not a source name: lowercase letters, digits and _, starting with a letter"),
            );
        }
        let Some(d) = v.as_table() else {
            ck.bad(
                p,
                "a source is a table: [context.<name>] doc = \"...\", model_doc = \"...\", kinds = [\"text\"]",
            );
            continue;
        };
        ck.only(d, &p, &["doc", "model_doc", "kinds"]);
        let doc = ck.required_string(d, &p, "doc").unwrap_or_default();
        if doc.trim().is_empty() && d.contains_key("doc") {
            ck.bad(
                path_of(&p, "doc"),
                "doc is empty: say what the source holds",
            );
        } else if doc.chars().count() > SOURCE_DOC_MAX {
            ck.bad(
                path_of(&p, "doc"),
                format!("doc is at most {SOURCE_DOC_MAX} characters"),
            );
        }
        let model_doc = ck.required_string(d, &p, "model_doc").unwrap_or_default();
        if model_doc.trim().is_empty() && d.contains_key("model_doc") {
            ck.bad(
                path_of(&p, "model_doc"),
                "model_doc is empty: tell the agent when to search this source",
            );
        } else if model_doc.len() > TOOL_DOC_MAX {
            ck.bad(
                path_of(&p, "model_doc"),
                format!("model_doc is at most {TOOL_DOC_MAX} bytes"),
            );
        }
        let kinds = source_kinds(ck, d, &p);
        m.context.insert(
            name.clone(),
            ContextDecl {
                doc,
                model_doc,
                kinds,
            },
        );
    }
}

/// A source's `kinds`: one or more of `text`, `diff` and `log`, each once.
fn source_kinds(ck: &mut Ck<'_>, d: &Table, p: &[String]) -> Vec<String> {
    let allowed = h7_svc_context::KINDS;
    let at = path_of(p, "kinds");
    if !d.contains_key("kinds") {
        ck.bad(
            at,
            format!("kinds is required: one or more of {}", allowed.join(", ")),
        );
        return Vec::new();
    }
    // Not a list of text: that one problem is enough.
    let Some(kinds) = ck.strings(d, p, "kinds", false) else {
        return Vec::new();
    };
    if kinds.is_empty() {
        ck.bad(
            at.clone(),
            format!(
                "kinds lists nothing: give one or more of {}",
                allowed.join(", ")
            ),
        );
    }
    let mut out: Vec<String> = Vec::new();
    for kind in kinds {
        if kind == h7_svc_context::RESERVED_KIND {
            ck.refuse(
                codes::MANIFEST_RESERVED,
                at.clone(),
                format!(
                    "kind {kind:?} is not in this H7: it is kept for a later H7; use {}",
                    allowed.join(", ")
                ),
            );
        } else if !allowed.contains(&kind.as_str()) {
            ck.bad(
                at.clone(),
                format!("{kind:?} is not a kind: use {}", allowed.join(", ")),
            );
        } else if out.contains(&kind) {
            ck.bad(at.clone(), format!("{kind} is listed twice"));
        } else {
            out.push(kind);
        }
    }
    out
}

/// `context:provide` comes from `[context.<source>]` tables only: one way
/// to say it. A plugin lists `context` under `[services]` only to read.
fn provide_listed(ck: &mut Ck<'_>, m: &Manifest) {
    let listed =
        (m.services.get(CONTEXT_KEY)).is_some_and(|s| s.scopes.iter().any(|x| x == PROVIDE));
    if listed {
        ck.bad(
            path!["services", CONTEXT_KEY],
            "provide is not listed under [services]: declare each source you provide as \
             [context.<name>] with doc, model_doc and kinds, which grants context:provide",
        );
    }
}

/// `[provides]` and `[uses]`: the named interfaces H7 defines that the
/// plugin provides, at a version such as `"1.0"`, or uses, in a range
/// such as `"^1.0"` (plugin API v3 13.2). Plugin API 3 only. What a
/// provider must have for each one is the check's (`check/interfaces.rs`).
fn interfaces(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest, api3: bool) {
    let defs = crate::interfaces::INTERFACES;
    let known = crate::interfaces::names(defs);
    let unknown = |name: &str| {
        let hint = crate::manifest::did_you_mean(name, &known)
            .map(|k| format!("; did you mean {k}?"))
            .unwrap_or_default();
        format!(
            "{name:?} is not an interface H7 defines{hint}; the interfaces are {}",
            known.join(", ")
        )
    };
    for table in ["provides", "uses"] {
        let Some(entries) = ck.table(t, &[], table) else {
            continue;
        };
        if !api3 {
            ck.bad(
                path![table],
                format!(
                    "[{table}] is plugin API 3: write schema = 4 (h7-server plugin migrate rewrites it)"
                ),
            );
            continue;
        }
        for (name, v) in entries {
            // `x-` keys are free and declare nothing.
            if name.starts_with("x-") {
                continue;
            }
            let p = path![table, name];
            if crate::interfaces::named(defs, name).next().is_none() {
                ck.bad(p, unknown(name));
                continue;
            }
            let Some(text) = v.as_str() else {
                let want = if table == "provides" {
                    "a version such as \"1.0\""
                } else {
                    "a version range such as \"^1.0\""
                };
                ck.bad(p, format!("{name}: {table} {want}"));
                continue;
            };
            if table == "provides" {
                match crate::interfaces::parse_version(text) {
                    Some(version) => {
                        if crate::interfaces::provided(defs, name, &version).is_none() {
                            let have: Vec<String> = crate::interfaces::named(defs, name)
                                .map(|i| format!("{}.{}", i.major, i.minor))
                                .collect();
                            ck.bad(
                                p,
                                format!(
                                    "H7 defines {name} {}, so it cannot be provided at {text}",
                                    have.join(" and ")
                                ),
                            );
                            continue;
                        }
                        m.provides.insert(name.clone(), version);
                    }
                    None => ck.bad(
                        p,
                        format!("{name}: provides a version such as \"1.0\", not {text:?}"),
                    ),
                }
                continue;
            }
            let Some(range) = ck.req(text, p.clone()) else {
                continue;
            };
            if crate::interfaces::accepted(defs, name, &range)
                .next()
                .is_none()
            {
                ck.bad(
                    p,
                    format!("no version of {name} that H7 defines is in {text:?}"),
                );
                continue;
            }
            m.uses.insert(name.clone(), range);
        }
    }
}

/// A tool's `input`: its JSON Schema, inline in `plugin.toml`. An object
/// schema (the agent passes the arguments as one object) of at most
/// [`TOOL_SCHEMA_MAX`] bytes as JSON, using only [`SCHEMA_KEYS`].
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn tool_input(v: &Value) -> Result<serde_json::Value, String> {
    if !v.is_table() {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err(
            "input is the tool's JSON Schema, an inline table: input = { type = \"object\", properties = { ... } }"
                .into(),
        );
    }
    let input = crate::manifest::json::toml_to_json(v);
    let size = serde_json::to_string(&input).map_or(usize::MAX, |s| s.len());
    if size > TOOL_SCHEMA_MAX {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err(format!(
            "input is {size} bytes as JSON; a tool's input schema is at most {} KiB",
            TOOL_SCHEMA_MAX >> 10
        ));
    }
    if input.get("type").and_then(serde_json::Value::as_str) != Some("object") {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err(
            "input needs type = \"object\": the agent passes a tool's arguments as one object"
                .into(),
        );
    }
    schema_shape(&input, "input")
        .map(|()| input)
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        .map_err(|e| format!("{e}; a tool's input takes {}", SCHEMA_KEYS.join(", ")))
}

/// Checks one schema of a tool's input, and those under it; `at` names
/// it in the problem, as dotted keys.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn schema_shape(schema: &serde_json::Value, at: &str) -> Result<(), String> {
    use serde_json::Value as J;
    let Some(schema) = schema.as_object() else {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err(format!("{at} is not a schema (a table)"));
    };
    let json_type = |t: &J| t.as_str().is_some_and(|t| JSON_TYPES.contains(&t));
    for (key, v) in schema {
        let here = format!("{at}.{key}");
        let fine = match key.as_str() {
            "type" => {
                json_type(v)
                    || v.as_array()
                        .is_some_and(|a| !a.is_empty() && a.iter().all(json_type))
            }
            "description" => v.is_string(),
            "default" => true,
            "enum" => v.as_array().is_some_and(|a| !a.is_empty()),
            "required" => v.as_array().is_some_and(|a| {
                let names: Vec<_> = a.iter().filter_map(J::as_str).collect();
                let unique: std::collections::BTreeSet<_> = names.iter().collect();
                names.len() == a.len() && unique.len() == a.len()
            }),
            "items" => {
                schema_shape(v, &here)?;
                true
            }
            "properties" => {
                let Some(props) = v.as_object() else {
                    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                    return Err(format!("{here} is not a table of schemas"));
                };
                for (name, prop) in props {
                    schema_shape(prop, &format!("{here}.{name}"))?;
                }
                true
            }
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            _ => return Err(format!("{here} is not a keyword H7 takes")),
        };
        if !fine {
            let what = match key.as_str() {
                "type" => format!("one of {}, or a list of them", JSON_TYPES.join(", ")),
                "description" => "a string".to_string(),
                "enum" => "a list of at least one value".to_string(),
                _ => "a list of distinct names".to_string(),
            };
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!("{here} must be {what}"));
        }
    }
    Ok(())
}

/// `[services]`: each service with its range, scopes and parameters.
/// Runs after `[tools]`, which fills the Tools parameter.
/// With `api3` (schema 4), every key is a schema service at a range its
/// schema version meets; a 0.5 key or range fails with a `migrate` hint.
fn services_table(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest, api3: bool) {
    let declared = ck.table(t, &[], "services");
    if !declared.is_some_and(|s| s.contains_key("tools")) {
        for tool in m.tools.keys() {
            ck.bad(
                path!["tools", tool],
                format!(
                    "a tool needs the Tools service: add tools = \"{}\" under [services]",
                    range_for("tools", api3)
                ),
            );
        }
    }
    let Some(declared) = declared else {
        return;
    };
    let mut keys: Vec<&str> = (registry::GRANTS.iter().map(|g| g.key))
        .chain(services::SERVICES.iter().map(|s| s.key))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    for (key, v) in declared {
        // `x-` keys are free and grant nothing.
        if key.starts_with("x-") {
            continue;
        }
        let p = path!["services", key];
        // A hook point's scope comes from its `[hooks.<key>]` table only
        // (plugin API v3 8.4): one way to say it.
        if key == HOOKS_KEY {
            ck.bad(
                p,
                "hooks is not listed under [services]: declare each hook point you use as \
                 [hooks.<point>], such as [hooks.tool_check], which grants its scope",
            );
            continue;
        }
        // Jobs come from their `[schedule.<name>]` tables only (plugin API
        // v3 23.5): one way to say it.
        if key == SCHEDULE_KEY && api3 {
            ck.bad(
                p,
                "schedule is not listed under [services]: declare each job you set as \
                 [schedule.<name>] with why = \"...\", which grants schedule:jobs",
            );
            continue;
        }
        if api3 {
            api3_service(ck, key, v, &p, &keys, m);
            continue;
        }
        // A schema service takes the schema's scopes and params (contract
        // spec 7.1), unless it is also a 0.5 key asked for at a range the
        // schema's version does not meet (`git = "^2.0"`): that one is
        // read with the 0.5 vocabulary below, and refused at start
        // (catalog::uses).
        if let Some(grant) = registry::grant(key)
            && (services::by_key(key).is_none() || meets(grant, v))
        {
            schema_service(ck, key, grant, v, &p, m);
            continue;
        }
        let Some(def) = services::by_key(key) else {
            let hint = crate::manifest::did_you_mean(key, &keys)
                .map(|k| format!("; did you mean {k}?"))
                .unwrap_or_default();
            ck.bad(p, format!("{key:?} is not a service{hint}"));
            continue;
        };
        let (range, range_path, table) = match v {
            Value::String(s) => (Some(s.clone()), p.clone(), None),
            Value::Table(d) => (
                ck.required_string(d, &p, "version"),
                path_of(&p, "version"),
                Some(d),
            ),
            _ => {
                ck.bad(
                    p,
                    "a service is a version range such as \"^2.0\", or { version = \"^2.0\", ... }",
                );
                continue;
            }
        };
        let mut svc = Service {
            req: range
                .and_then(|r| ck.req(&r, range_path))
                .unwrap_or(semver::VersionReq::STAR),
            scopes: Vec::new(),
            params: BTreeMap::new(),
            why: None,
        };
        if let Some(d) = table {
            let mut allowed = vec!["version", "scopes", "why"];
            allowed.extend(def.params.iter().map(|(n, _, _)| *n));
            ck.only(d, &p, &allowed);
            if let Some(scopes) = ck.strings(d, &p, "scopes", false) {
                match def.expand(&scopes) {
                    Ok(s) => svc.scopes = s,
                    Err(unknown) => {
                        let names = def.scope_names();
                        let message = if names.is_empty() {
                            format!("{} has no scopes", def.name)
                        } else {
                            format!(
                                "{unknown:?} is not a scope of {}: {}",
                                def.name,
                                names.join(", ")
                            )
                        };
                        ck.bad(path_of(&p, "scopes"), message);
                    }
                }
            }
            svc.why = why(ck, d, &p, false);
            for (param, kind, _) in def.params {
                if !d.contains_key(*param) {
                    continue;
                }
                let pp = path_of(&p, param);
                if *kind == Param::Tools {
                    ck.bad(
                        pp,
                        "the tools come from the [tools.<name>] tables; leave tools out of [services]",
                    );
                    continue;
                }
                if let Some(items) = ck.strings(d, &p, param, false) {
                    let required = def.params.iter().any(|(n, _, r)| n == param && *r);
                    match check_param(*kind, &items, required.then_some(def.name)) {
                        Ok(items) => {
                            svc.params.insert((*param).to_string(), items);
                        }
                        Err(e) => ck.bad(pp, e),
                    }
                }
            }
        }
        for (param, kind, required) in def.params {
            if *kind == Param::Tools {
                if m.tools.is_empty() {
                    ck.bad(
                        p.clone(),
                        "the Tools service needs at least one [tools.<name>] table",
                    );
                } else {
                    svc.params
                        .insert((*param).to_string(), m.tools.keys().cloned().collect());
                }
            } else if *required && !table.is_some_and(|d| d.contains_key(*param)) {
                ck.bad(
                    path_of(&p, param),
                    format!(
                        "{} needs {param} = [...]: write {key} = {{ version = \"^2.0\", {param} = [...] }}",
                        def.name
                    ),
                );
            }
        }
        m.services.insert(key.clone(), svc);
    }
}

/// `[services] <key>` in schema 4: a schema service at a range its
/// schema version meets. A 0.5 range or a 0.5 service fails, naming what
/// to write and `h7-server plugin migrate`, which rewrites it.
fn api3_service(
    ck: &mut Ck<'_>,
    key: &str,
    v: &Value,
    p: &[String],
    keys: &[&str],
    m: &mut Manifest,
) {
    match registry::grant(key) {
        Some(grant) if meets(grant, v) => schema_service(ck, key, grant, v, p, m),
        Some(grant) => {
            let (major, minor, patch) = grant.version;
            ck.bad(
                p.to_vec(),
                format!(
                    "{key} is {major}.{minor}.{patch} in plugin API 3, which this range does not \
                     match; write \"^{major}.0\" (h7-server plugin migrate rewrites it)"
                ),
            );
        }
        None if services::by_key(key).is_some() => ck.bad(
            p.to_vec(),
            format!(
                "{key} is a 0.5 service with no plugin API 3 path; remove it and its calls \
                 (h7-server plugin migrate lists what to change)"
            ),
        ),
        None => {
            let schema: Vec<&str> = (keys.iter().copied())
                .filter(|k| registry::grant(k).is_some())
                .collect();
            let hint = crate::manifest::did_you_mean(key, &schema)
                .map(|k| format!("; did you mean {k}?"))
                .unwrap_or_default();
            ck.bad(p.to_vec(), format!("{key:?} is not a service{hint}"));
        }
    }
}

/// The range to suggest for service `key`: its schema version's major in
/// schema 4, the 0.5 range in schema 3.
fn range_for(key: &str, api3: bool) -> String {
    match registry::grant(key) {
        Some(grant) if api3 => format!("^{}.0", grant.version.0),
        _ => "^2.0".to_string(),
    }
}

/// Whether the range `v` asks for meets the schema's version of `grant`.
/// A range that does not parse counts as met: the schema reading reports
/// it.
fn meets(grant: &ServiceGrant, v: &Value) -> bool {
    let range = match v {
        Value::String(s) => Some(s.as_str()),
        Value::Table(d) => d.get("version").and_then(Value::as_str),
        _ => None,
    };
    let (major, minor, patch) = grant.version;
    let have = semver::Version::new(major.into(), minor.into(), patch.into());
    range
        .and_then(|r| semver::VersionReq::parse(r).ok())
        .is_none_or(|req| req.matches(&have))
}

/// `[services] <key>` for a schema service: a range, or `{ version, why,
/// scopes, <params> }` with the scopes and params `GRANTS` gives it. A
/// listed scope must be one a plugin may hold; the host checks the range
/// and the tier at start (catalog::uses).
fn schema_service(
    ck: &mut Ck<'_>,
    key: &str,
    grant: &'static ServiceGrant,
    v: &Value,
    p: &[String],
    m: &mut Manifest,
) {
    let name = crate::catalog::by_key(key).map_or(key, |d| d.name);
    let (range, range_path, table) = match v {
        Value::String(s) => (Some(s.clone()), p.to_vec(), None),
        Value::Table(d) => (
            ck.required_string(d, p, "version"),
            path_of(p, "version"),
            Some(d),
        ),
        _ => {
            ck.bad(
                p.to_vec(),
                "a service is a version range such as \"^1.0\", or { version = \"^1.0\", ... }",
            );
            return;
        }
    };
    let mut svc = Service {
        req: range
            .and_then(|r| ck.req(&r, range_path))
            .unwrap_or(semver::VersionReq::STAR),
        scopes: Vec::new(),
        params: BTreeMap::new(),
        why: None,
    };
    if let Some(d) = table {
        let mut allowed = vec!["version", "scopes", "why"];
        allowed.extend(grant.params.iter().map(|q| q.name));
        ck.only(d, p, &allowed);
        if let Some(scopes) = ck.strings(d, p, "scopes", false) {
            match listed_scopes(grant, name, &scopes) {
                Ok(s) => svc.scopes = s,
                Err(message) => ck.bad(path_of(p, "scopes"), message),
            }
        }
        svc.why = why(ck, d, p, false);
        for param in grant.params {
            if !d.contains_key(param.name) {
                continue;
            }
            if let Some(items) = ck.strings(d, p, param.name, false) {
                let kind = match param.kind {
                    ParamKind::Programs => Param::Programs,
                    ParamKind::Hosts => Param::Hosts,
                    ParamKind::Paths => Param::Paths,
                    ParamKind::EnumList => Param::OneOf(param.values),
                    ParamKind::ToolList => Param::Tools,
                };
                match check_param(kind, &items, param.required.then_some(name)) {
                    Ok(items) => {
                        svc.params.insert(param.name.to_string(), items);
                    }
                    Err(e) => ck.bad(path_of(p, param.name), e),
                }
            }
        }
    }
    for param in grant.params.iter().filter(|q| q.required) {
        if !table.is_some_and(|d| d.contains_key(param.name)) {
            let (major, minor, _) = grant.version;
            ck.bad(
                path_of(p, param.name),
                format!(
                    "{name} needs {0} = [...]: write {key} = {{ version = \"^{major}.{minor}\", {0} = [...] }}",
                    param.name
                ),
            );
        }
    }
    m.services.insert(key.to_string(), svc);
}

/// `scopes` with every scope they imply, sorted. `Err` names the first
/// listed one that is not a scope of the service, or that no plugin may
/// hold, with the scopes a plugin may list. An implied scope no plugin may
/// hold is left out, as `catalog::held` does.
fn listed_scopes(
    grant: &ServiceGrant,
    name: &str,
    scopes: &[String],
    // h7-lint: allow(plain-error) the text is the Problem message
) -> Result<Vec<String>, String> {
    let choices = crate::catalog::choices(grant);
    let said = if choices.is_empty() {
        format!("{name} has no scopes a plugin may list")
    } else {
        format!("the scopes of {name} are {}", choices.join(", "))
    };
    let mut todo: Vec<String> = Vec::new();
    for s in scopes {
        let Some(scope) = grant.scope(s) else {
            // h7-lint: allow(plain-error) the text is the Problem message
            return Err(format!("{s:?} is not a scope of {name}; {said}"));
        };
        if !scope.grantable {
            // h7-lint: allow(plain-error) the text is the Problem message
            return Err(format!("no plugin may hold {name} scope {s:?}; {said}"));
        }
        todo.push(s.clone());
    }
    let mut out: Vec<String> = Vec::new();
    while let Some(s) = todo.pop() {
        let Some(scope) = grant.scope(&s).filter(|scope| scope.grantable) else {
            continue;
        };
        if !out.contains(&s) {
            todo.extend(scope.implies.iter().map(|i| (*i).to_string()));
            out.push(s);
        }
    }
    out.sort();
    Ok(out)
}

/// The `why`, refused when empty or longer than [`WHY_MAX`]. `required`:
/// the table needs one, so leaving it out is no fix.
fn why(ck: &mut Ck<'_>, d: &Table, p: &[String], required: bool) -> Option<String> {
    let why = ck.string(d, p, "why");
    if let Some(text) = &why {
        if text.trim().is_empty() {
            let fix = if required {
                "why is empty: say why"
            } else {
                "why is empty: say why, or leave it out"
            };
            ck.bad(path_of(p, "why"), fix);
        } else if text.chars().count() > WHY_MAX {
            ck.bad(
                path_of(p, "why"),
                format!("why is at most {WHY_MAX} characters"),
            );
        }
    }
    why
}

/// A parameter's items, checked and normalized (no duplicates).
/// `required_by` names the service when the parameter is required.
fn check_param(
    kind: Param,
    items: &[String],
    required_by: Option<&str>,
    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
) -> Result<Vec<String>, String> {
    if items.is_empty() {
        return Err(match required_by {
            Some(service) => format!("lists nothing; {service} needs at least one"),
            None => "lists nothing; leave it out instead".into(),
        });
    }
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let item = match kind {
            Param::Programs if program_name(item) => item.clone(),
            Param::Programs => {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("{item:?} must be a program name, such as \"git\""));
            }
            Param::Hosts => normalize_host(item)?,
            Param::Paths if portable_path(item) => item.trim_end_matches('/').to_string(),
            Param::Paths => {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!(
                    "{item:?} must be {} or a path under one, such as \"$data/cache\": parts joined by /, each a name Windows allows too (no \\ : < > \" | ? *, no . or .., no device name such as NUL, no trailing dot or space)",
                    PATH_ROOTS.join(", ")
                ));
            }
            Param::OneOf(values) if values.contains(&item.as_str()) => item.clone(),
            Param::OneOf(values) => {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err(format!("{item:?} must be one of {}", values.join(", ")));
            }
            Param::Tools => item.clone(),
        };
        if !out.contains(&item) {
            out.push(item);
        }
    }
    Ok(out)
}

/// An Fs path that means the same on every system: a root, then parts
/// joined by single `/`s, each one [`portable_part`].
fn portable_path(item: &str) -> bool {
    let Some(rest) = PATH_ROOTS.iter().find_map(|r| item.strip_prefix(*r)) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(rest) = rest.strip_prefix('/') else {
        return false;
    };
    // One trailing `/` is allowed (`$data/`); `$data//` is not.
    if rest.is_empty() {
        return true;
    }
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    rest.split('/').all(portable_part)
}

/// A path part every system can make: not empty, `.` or `..`, at most 255
/// bytes (NTFS counts 255 UTF-16 units, ext4 and APFS 255 bytes), no `\`,
/// `:` or other character Windows refuses, not a Windows device name, and
/// not ending in a dot or a space (Windows drops them).
fn portable_part(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part.len() <= PART_MAX
        && !part.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
        && !part.chars().any(char::is_control)
        && !part.ends_with(['.', ' '])
        && !device_name(part)
}

/// `[load]`: the triggers, eager and the heap limit. Runs after the
/// tables its triggers name.
fn load(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    m.load.memory = MEMORY_DEFAULT;
    let at = path!["load"];
    let mut eager_set = None;
    if let Some(load) = ck.table(t, &[], "load") {
        let keys: &[&str] = match m.schema {
            4 => &["on", "eager", "eager_why", "memory"],
            _ => &["on", "eager", "memory"],
        };
        only(ck, load, "load", keys, m.schema == 4);
        for (i, trigger) in (ck.strings(load, &at, "on", false).unwrap_or_default())
            .into_iter()
            .enumerate()
        {
            match check_trigger(&trigger, m) {
                Ok(()) => m.load.on.push(trigger),
                Err(e) => ck.bad(path!["load", "on", i.to_string()], e),
            }
        }
        eager_set = ck.boolean(load, &at, "eager");
        m.load.eager_why = ck.string(load, &at, "eager_why");
        if let Some(v) = load.get("memory") {
            match parse_size(v) {
                Ok(n) if (MEMORY_MIN..=MEMORY_MAX).contains(&n) => m.load.memory = n,
                Ok(_) => ck.bad(
                    path!["load", "memory"],
                    format!(
                        "memory is from {} to {} MiB",
                        MEMORY_MIN >> 20,
                        MEMORY_MAX >> 20
                    ),
                ),
                Err(e) => ck.bad(path!["load", "memory"], format!("memory: {e}")),
            }
        }
    }
    // The schema's `eager` scopes (contract spec 7.1), or a 0.5 key's,
    // then the scope of a declared hook point (`hooks check`).
    let forced = (m.services.iter())
        .find_map(|(key, s)| {
            let scope = crate::catalog::eager_scope(key, &s.scopes)
                .or_else(|| services::by_key(key).and_then(|def| def.eager(&s.scopes)))?;
            Some(format!("{key} {scope}"))
        })
        .or_else(|| m.hooks.keys().find_map(|key| eager_hook(key)));
    m.load.eager = eager_set.unwrap_or(false);
    if let Some(why) = forced {
        if eager_set == Some(false) {
            ck.bad(
                path!["load", "eager"],
                format!("a plugin with {why} loads at start; remove eager = false"),
            );
        }
        m.load.eager = true;
    }
    m.load.lazy = !m.load.eager;
}

/// `hooks check` when the hook point with schema key `key` (`tool_check`)
/// needs a scope that loads the plugin at start (plugin API v3 8.1).
fn eager_hook(key: &str) -> Option<String> {
    let (service, name) = registry::hook(key)?.scope.split_once(':')?;
    let scope = registry::grant(service)?.scope(name)?;
    scope.eager.then(|| format!("{service} {name}"))
}

/// Checks one `[load] on` trigger against the rest of the manifest.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn check_trigger(trigger: &str, m: &Manifest) -> Result<(), String> {
    let Some((kind, value)) = trigger.split_once(':') else {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err(format!(
            "{trigger:?} is not a trigger such as \"command:wt\" ({})",
            TRIGGERS.join(", ")
        ));
    };
    if value.is_empty() {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err(format!("{trigger:?} names nothing after {kind}:"));
    }
    match kind {
        "command" if m.commands.contains_key(value) => Ok(()),
        "command" if value == "*" && !m.commands.is_empty() => Ok(()),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        "command" if value == "*" => Err("command:* needs at least one [commands] table".into()),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        "command" => Err(format!("/{value} is not declared in [commands]")),
        "key" => match value.strip_prefix(&format!("{}.", m.name)) {
            Some(action) if m.keys.contains_key(action) => Ok(()),
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            Some(action) => Err(format!("{action:?} is not declared in [keys]")),
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            None => Err(format!(
                "{value:?}: name one of this plugin's actions, as {}.<action>",
                m.name
            )),
        },
        "event" => {
            let (service, signal) = value.split_once('.').unwrap_or((value, ""));
            // A 0.6 schema event, such as plugins.started: the plugin host
            // subscribes to it for the plugin (decision 12).
            if schema_event(service, signal) {
                return Ok(());
            }
            // The plugin need not declare the service to load on it.
            let known = schema_events(service);
            if known.is_empty() {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                Err(format!(
                    "{service:?} is not a service with events, such as plugins"
                ))
            } else {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                Err(format!(
                    "{signal:?} is not an event of {service}: {}",
                    known.join(", ")
                ))
            }
        }
        "file"
            if relative_glob(value)
                && value != "."
                && !value.contains(['/', '\\'])
                && !value.contains("**") =>
        {
            Ok(())
        }
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        "file" => Err(format!(
            "{value:?} must be a name or pattern at the folder's root, such as \"Cargo.toml\" or \"*.csproj\" (no / and no **)"
        )),
        "folder"
            if relative_glob(value)
                && !value.contains('\\')
                && value.split('/').any(|part| !matches!(part, "" | ".")) =>
        {
            Ok(())
        }
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        "folder" => Err(format!(
            "{value:?} must be a path glob joined by /, such as \"**/h7*\" (no \\, : or ..)"
        )),
        "row" => {
            let (row, kind) = match value.split_once(':') {
                Some((row, kind)) => (row, Some(kind)),
                None => (value, None),
            };
            match kind {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                _ if !ROW_KINDS.contains(&row) => Err(format!(
                    "{row:?} is not a row kind: {}",
                    ROW_KINDS.join(", ")
                )),
                None => Ok(()),
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                Some("") => Err(format!("{trigger:?} names nothing after {row}:")),
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                Some(_) if row != "tool" => Err(format!(
                    "{trigger:?}: only a tool row takes a kind, as row:tool:edit"
                )),
                Some(kind) if TOOL_KINDS.contains(&kind) => Ok(()),
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                Some(kind) => Err(format!(
                    "{kind:?} is not a tool kind: {}",
                    TOOL_KINDS.join(", ")
                )),
            }
        }
        "tool" if m.tools.contains_key(value) => Ok(()),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        "tool" => Err(format!("{value:?} is not declared in [tools]")),
        "schedule" if m.schedule.contains_key(value) => Ok(()),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        "schedule" => Err(format!("{value:?} is not declared in [schedule]")),
        "context" if m.context.contains_key(value) => Ok(()),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        "context" => Err(format!("{value:?} is not declared in [context]")),
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        _ => Err(format!(
            "{kind:?} is not a trigger kind: {}",
            TRIGGERS.join(", ")
        )),
    }
}

/// The keys of a schema-4 `[errors.<code>]` (error codes spec 8.1), and
/// API 2's two, which are refused with what replaced them.
/// `caller_fault` and `link` are read so the rules can refuse them.
const ERROR_KEYS: &[&str] = &[
    "title",
    "message",
    "next",
    "fix",
    "doc",
    "class",
    "severity",
    "fixer",
    "retry",
    "show",
    "fields",
    "once",
    "replaces",
    "deprecated",
    "caller_fault",
    "link",
    "level",
    "help",
];

/// `[errors]` in schema 4 (plugin API 3, error codes spec 8.1): each code
/// takes the core keys and passes the rules of spec 6.7. `x-` keys are
/// free and declare nothing.
fn api3_errors(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    let Some(errors) = ck.table(t, &[], "errors") else {
        return;
    };
    for (code, v) in errors {
        if code.starts_with("x-") {
            continue;
        }
        let p = path!["errors", code];
        if !valid_local_code(code) {
            ck.bad(
                p,
                format!("{code:?} is not an error code: lowercase letters, digits and _"),
            );
            continue;
        }
        let Some(e) = v.as_table() else {
            ck.bad(p, "an error is a table: [errors.<code>] title = \"...\"");
            continue;
        };
        let full = format!("{}/{code}", m.name);
        if let Some(doc) = api3_error(ck, e, &p, &full) {
            m.errors.insert(code.clone(), doc);
        }
    }
}

/// One schema-4 `[errors.<code>]`; `full` is `<plugin>/<code>`. None when
/// a required key is missing or a value does not read.
fn api3_error(ck: &mut Ck<'_>, e: &Table, p: &[String], full: &str) -> Option<ErrorDoc> {
    ck.only(e, p, ERROR_KEYS);
    for (old, new) in [
        ("level", "severity"),
        ("help", "next (the person's step) and fix (the author's)"),
    ] {
        if e.contains_key(old) {
            ck.bad(
                path_of(p, old),
                format!(
                    "plugin API 3 writes {new} instead of {old}; h7 plugin migrate rewrites it"
                ),
            );
        }
    }
    let title = ck.required_string(e, p, "title");
    let message = ck.required_string(e, p, "message");
    let class = word::<Class>(ck, e, p, "class", true);
    let severity = word::<Severity>(ck, e, p, "severity", true);
    let fixer = word(ck, e, p, "fixer", false).unwrap_or(Fixer::Author);
    // H7 never retries a plugin's call for it (error codes spec 21, risk 6).
    let retry = match word(ck, e, p, "retry", false).unwrap_or(Retry::No) {
        Retry::Auto => Retry::Yes,
        retry => retry,
    };
    let show = word(ck, e, p, "show", false).unwrap_or(Show::Message);
    let link = word::<Link>(ck, e, p, "link", false);
    let caller_fault = ck.boolean(e, p, "caller_fault").unwrap_or(false);
    let next = ck.string(e, p, "next").unwrap_or_default();
    let fix = ck.string(e, p, "fix").unwrap_or_default();
    let doc = ck.string(e, p, "doc").unwrap_or_default();
    let fields = ck.strings(e, p, "fields", false).unwrap_or_default();
    let once = ck.strings(e, p, "once", false).unwrap_or_default();
    let replaces = ck.strings(e, p, "replaces", false).unwrap_or_default();
    let deprecated = ck.version(e, p, "deprecated").map(|v| v.to_string());
    let (title, message, class, severity) = (title?, message?, class?, severity?);
    if next.trim().is_empty() && !matches!(fixer, Fixer::Author | Fixer::Nobody) {
        ck.bad(
            path_of(p, "next"),
            "next is required unless fixer is author or none: what the person can do now",
        );
    }
    let field_refs: Vec<&str> = fields.iter().map(String::as_str).collect();
    let once_refs: Vec<&str> = once.iter().map(String::as_str).collect();
    let decl = ErrorDecl {
        code: full,
        area: full.split_once('/').map_or(full, |(owner, _)| owner),
        class,
        severity,
        fixer,
        retry,
        show,
        caller_fault,
        link,
        message: &message,
        next: &next,
        fix: &fix,
        fields: &field_refs,
        once: &once_refs,
    };
    for broken in h7_errors::rules::check(&decl) {
        ck.bad(path_of(p, broken.key), broken.message);
    }
    Some(ErrorDoc {
        title,
        message,
        next,
        fix,
        doc,
        class,
        severity,
        fixer,
        retry,
        show,
        fields,
        once,
        replaces,
        deprecated,
    })
}

/// A key whose value is one of the words `W` takes; with `required`, a
/// missing key is a problem too.
fn word<W: Word>(ck: &mut Ck<'_>, e: &Table, p: &[String], key: &str, required: bool) -> Option<W> {
    let text = if required {
        ck.required_string(e, p, key)?
    } else {
        ck.string(e, p, key)?
    };
    let found = W::from_word(&text);
    if found.is_none() {
        let words: Vec<&str> = W::all().iter().map(|w| w.word()).collect();
        ck.bad(
            path_of(p, key),
            format!("{key} {text:?} is not one of {}", words.join(", ")),
        );
    }
    found
}

/// `[exports] version`: the version of what it exports.
fn exports(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    let Some(exports) = ck.table(t, &[], "exports") else {
        return;
    };
    let at = path!["exports"];
    ck.only(exports, &at, &["version"]);
    if !exports.contains_key("version") {
        ck.bad(
            path!["exports", "version"],
            "[exports] needs version = \"1.0.0\"",
        );
    }
    m.exports = Some(Exports {
        version: ck.version(exports, &at, "version"),
        ..Exports::default()
    });
}

/// `[storage]`: one quota and the named stores.
fn storage(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    let Some(storage) = ck.table(t, &[], "storage") else {
        return;
    };
    let at = path!["storage"];
    only(ck, storage, "storage", &["quota", "stores"], m.schema == 4);
    let quota = match storage.get("quota") {
        None => QUOTA_DEFAULT,
        Some(v) => match parse_size(v) {
            Ok(n) if n <= QUOTA_MAX => n,
            Ok(_) => {
                ck.bad(
                    path!["storage", "quota"],
                    format!("quota is at most {} MiB", QUOTA_MAX >> 20),
                );
                QUOTA_DEFAULT
            }
            Err(e) => {
                ck.bad(path!["storage", "quota"], format!("quota: {e}"));
                QUOTA_DEFAULT
            }
        },
    };
    let mut stores = BTreeMap::new();
    if let Some(declared) = ck.table(storage, &at, "stores") {
        for (name, v) in declared {
            if name.starts_with("x-") {
                continue;
            }
            let p = path!["storage", "stores", name];
            if !setting_key(name) {
                ck.bad(
                    p.clone(),
                    format!("{name:?} is not a store name: lowercase letters, digits and _"),
                );
            }
            let Some(s) = v.as_table() else {
                ck.bad(
                    p,
                    "a store is a table: [storage.stores.<name>] scope = \"...\"",
                );
                continue;
            };
            if let Some(store) = store(ck, s, &p) {
                stores.insert(name.clone(), store);
            }
        }
    }
    m.storage = Some(Storage {
        quota,
        files: false,
        log_quota: 0,
        stores,
    });
}

fn store(ck: &mut Ck<'_>, s: &Table, p: &[String]) -> Option<Store> {
    ck.only(s, p, &["scope", "version", "schema", "record", "inherit"]);
    let scope = ck.required_string(s, p, "scope");
    if let Some(scope) = &scope
        && !STORE_SCOPES.contains(&scope.as_str())
    {
        ck.bad(
            path_of(p, "scope"),
            format!("scope {scope:?} must be {}", STORE_SCOPES.join(", ")),
        );
    }
    let version = match ck.integer(s, p, "version") {
        None if !s.contains_key("version") => {
            ck.bad(
                path_of(p, "version"),
                "a store needs version = 1, raised when its schema changes",
            );
            None
        }
        None => None,
        Some(n) => match u32::try_from(n) {
            Ok(n) if n >= 1 => Some(n),
            _ => {
                ck.bad(path_of(p, "version"), "version is a whole number from 1");
                None
            }
        },
    };
    let schema = match s.get("schema") {
        Some(v) => store_type(ck, v, path_of(p, "schema")),
        None => {
            ck.bad(
                path_of(p, "schema"),
                "a store needs schema: a type such as \"string\", or a table of them",
            );
            None
        }
    };
    let record = ck.boolean(s, p, "record").unwrap_or(false);
    let inherit = ck.boolean(s, p, "inherit").unwrap_or(false);
    if inherit && scope.as_deref() != Some("thread") {
        ck.bad(
            path_of(p, "inherit"),
            "inherit is only for a scope = \"thread\" store",
        );
    }
    Some(Store {
        scope: scope?,
        version: version?,
        schema: schema?,
        record,
        inherit,
    })
}

/// A store's value type: `"string[]"`, `"number?"`, or a table of types.
fn store_type(ck: &mut Ck<'_>, v: &Value, p: Vec<String>) -> Option<StoreType> {
    match v {
        Value::String(text) => {
            let (rest, optional) = match text.strip_suffix('?') {
                Some(rest) => (rest, true),
                None => (text.as_str(), false),
            };
            let (base, list) = match rest.strip_suffix("[]") {
                Some(base) => (base, true),
                None => (rest, false),
            };
            if STORE_TYPES.contains(&base) {
                Some(StoreType::Atom {
                    base: base.to_string(),
                    list,
                    optional,
                })
            } else {
                ck.bad(
                    p,
                    format!(
                        "{text:?} is not a type: {}, with [] for a list and ? for optional",
                        STORE_TYPES.join(", ")
                    ),
                );
                None
            }
        }
        Value::Table(t) => {
            let mut fields = BTreeMap::new();
            for (field, v) in t {
                // `x-` keys are free and declare nothing (spec 13.2); a
                // field name cannot hold a `-`, so none is lost.
                if field.starts_with("x-") {
                    continue;
                }
                let fp = path_of(&p, field);
                let b = field.as_bytes();
                if !b
                    .first()
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                    || !b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    ck.bad(fp.clone(), format!("{field:?} is not a field name"));
                }
                if let Some(ty) = store_type(ck, v, fp) {
                    fields.insert(field.clone(), ty);
                }
            }
            // Empty, or only `x-` keys: no field is declared.
            if t.keys().all(|k| k.starts_with("x-")) {
                ck.bad(p, "a type is text such as \"string\", or a table of types");
                return None;
            }
            Some(StoreType::Table(fields))
        }
        _ => {
            ck.bad(p, "a type is text such as \"string\", or a table of types");
            None
        }
    }
}
