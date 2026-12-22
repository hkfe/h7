//! Schema 3: the plugin API v2's `plugin.toml` (design spec 4.5, 7.3 and
//! 13.1). What it shares with schema 2 (the plugin's identity, its
//! dependencies and conflicts, `[commands]`, `[settings]` and `[errors]`)
//! is read by schema 2's reader. New here: `[services]` with scopes and
//! parameters in place of `[permissions]`, `[load] on/eager/memory`,
//! `[keys.<action>]`, `folder = true` on a setting and `[h7] min` alone
//! (the services carry the versions). `[tools]`, `[storage]` and
//! `[exports]` must be tables; their services' tasks read them. Schema 3
//! has no `[events]`: plugins share through `[exports]`.

use semver::Version;
use toml::{Table, Value};

use super::{Ck, path_of};
use crate::hosts::{normalize_host, parse_size};
use crate::v2_services::{self, Service};
use crate::{KeyDecl, Manifest, ServiceDecl};

/// Every top-level key schema 3 knows (`x-*` keys are free).
const TOP: &[&str] = &[
    "schema",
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
    "settings",
    "errors",
    "exports",
    "storage",
];

/// The keys schema 2's reader reads for schema 3 as well.
const SHARED: &[&str] = &[
    "schema",
    "name",
    "version",
    "description",
    "authors",
    "license",
    "repository",
    "keywords",
    "changelog",
    "default",
    "dependencies",
    "conflicts",
    "commands",
    "settings",
    "errors",
];

/// The plugin API range a schema 3 manifest stands for.
const API: &str = "^2";

/// The trigger kinds of `[load] on` (spec 7.3).
const TRIGGERS: &[&str] = &["command", "key", "event", "file", "folder", "row", "tool"];

/// The modes of a key map (`apis/input`).
const MODES: &[&str] = &["global", "composer", "transcript", "surface"];

/// The most a VM's heap may be: 256 MiB (spec 7.1).
const MAX_MEMORY: u64 = 256 << 20;

/// The longest `why`, in characters (spec 13.2).
const MAX_WHY: usize = 200;

pub(super) fn v3(ck: &mut Ck<'_>) -> Option<Manifest> {
    let t = &ck.doc.table;
    let rest: Table = (t.iter())
        .filter(|(k, _)| k.as_str() != "permissions")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    ck.only(&rest, &[], TOP);
    if t.contains_key("permissions") {
        ck.bad(
            path!["permissions"],
            "schema 3 declares [services] instead of [permissions]",
        );
    }

    // Schema 2's reader, on a copy with only the keys it shares.
    let mut shared: Table = (t.iter())
        .filter(|(k, _)| SHARED.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    // `folder = true`: the setting may be set per folder (Settings:For).
    if let Some(Value::Table(settings)) = shared.get_mut("settings") {
        for (key, setting) in settings.iter_mut() {
            if let Some(folder) = setting.as_table_mut().and_then(|s| s.remove("folder"))
                && !folder.is_bool()
            {
                ck.bad(
                    path!["settings", key, "folder"],
                    "folder must be true or false",
                );
            }
        }
    }
    let mut h7 = Table::new();
    h7.insert("api".into(), Value::String(API.into()));
    if let Some(min) = t
        .get("h7")
        .and_then(Value::as_table)
        .and_then(|h| h.get("min"))
    {
        h7.insert("min".into(), min.clone());
    }
    shared.insert("h7".into(), Value::Table(h7));
    let doc = ck.doc.with_table(shared);
    let mut inner = Ck {
        doc: &doc,
        plugin: ck.plugin.clone(),
        problems: Vec::new(),
        lenient: false,
        headers_rule: false,
    };
    let read = super::v2(&mut inner);
    ck.problems.extend(inner.problems);
    // Its own keys are checked even when the shared ones failed.
    let mut m = read.unwrap_or_else(|| super::blank(ck.plugin.clone()));
    m.schema = crate::SCHEMA_V2;
    if let Ok(api) = semver::VersionReq::parse(API) {
        m.h7.api = api;
    }

    if let Some(h7) = ck.table(t, &[], "h7") {
        ck.only(h7, &["h7".to_string()], &["min"]);
    }
    services(ck, t, &mut m);
    // Keys first: a `key:` trigger names one of them.
    keys(ck, t, &mut m);
    load(ck, t, &mut m);
    for key in ["tools", "storage", "exports"] {
        ck.table(t, &[], key);
    }
    if let Some(categories) = t.get("categories")
        && !categories.is_array()
    {
        ck.bad(path!["categories"], "categories must be a list of text");
    }
    Some(m)
}

/// `[services]`: each a known service, its range matching the one H7
/// has, its scopes and parameters its own.
fn services(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    let Some(services) = ck.table(t, &[], "services") else {
        return;
    };
    for (key, v) in services {
        let p = path!["services", key];
        let Some(service) = v2_services::get(key) else {
            let known: Vec<&str> = v2_services::keys().collect();
            let hint = crate::did_you_mean(key, &known)
                .map(|k| format!("; did you mean {k}?"))
                .unwrap_or_default();
            ck.bad(p, format!("{key} is not a service{hint}"));
            continue;
        };
        let (range, at, decl) = match v {
            Value::String(range) => (Some(range.clone()), p.clone(), Some(declared(Vec::new()))),
            Value::Table(d) => {
                let decl = service_table(ck, service, d, &p);
                (
                    ck.required_string(d, &p, "version"),
                    path_of(&p, "version"),
                    decl,
                )
            }
            _ => {
                ck.bad(
                    p,
                    format!(
                        "a service is a version range, or {{ version = \"^2.0\", scopes = [...] }}: {key} = \"^2.0\""
                    ),
                );
                continue;
            }
        };
        let Some(range) = range else { continue };
        let Some(req) = ck.req(&range, at.clone()) else {
            continue;
        };
        let (major, minor, patch) = service.version;
        let has = Version::new(major.into(), minor.into(), patch.into());
        if !req.matches(&has) {
            ck.bad(
                at,
                format!("{key} {range} does not match the {key} this H7 has, {has}"),
            );
            continue;
        }
        if let Some(decl) = decl {
            m.services
                .insert(key.clone(), ServiceDecl { range: req, ..decl });
        }
    }
    // A scope that forces an eager load (approvals.narrow) does.
    let forced = (m.services.iter()).any(|(key, decl)| {
        let service = v2_services::get(key);
        (decl.scopes.iter()).any(|s| {
            service
                .and_then(|svc| svc.scope(s))
                .is_some_and(|s| s.eager)
        })
    });
    if forced {
        m.load.eager = true;
    }
}

/// A declaration of `scopes`; its range is set once read.
fn declared(scopes: Vec<String>) -> ServiceDecl {
    ServiceDecl {
        range: semver::VersionReq::STAR,
        scopes,
        why: None,
        params: Default::default(),
    }
}

/// `{ version, scopes, why, <params> }`; `None` when a part is wrong.
fn service_table(
    ck: &mut Ck<'_>,
    service: &Service,
    d: &Table,
    p: &[String],
) -> Option<ServiceDecl> {
    let mut allowed = vec!["version", "scopes", "why"];
    allowed.extend(service.params.iter().map(|param| param.name));
    ck.only(d, p, &allowed);
    let before = ck.problems.len();
    let scopes = ck.strings(d, p, "scopes", false).unwrap_or_default();
    for scope in &scopes {
        if service.scope(scope).is_none() {
            let names: Vec<&str> = service.scopes.iter().map(|s| s.name).collect();
            let known = if names.is_empty() {
                format!("{} has no scopes", service.key)
            } else {
                format!("its scopes are {}", names.join(", "))
            };
            ck.bad(
                path_of(p, "scopes"),
                format!("{scope} is not a scope of {}: {known}", service.key),
            );
        }
    }
    let why = ck.string(d, p, "why");
    if let Some(why) = &why
        && (why.trim().is_empty() || why.chars().count() > MAX_WHY)
    {
        ck.bad(
            path_of(p, "why"),
            format!("why is the reason shown at install: 1 to {MAX_WHY} characters"),
        );
    }
    let mut decl = declared(scopes);
    decl.why = why;
    for param in service.params {
        let Some(mut values) = ck.strings(d, p, param.name, false) else {
            if param.required && !d.contains_key(param.name) {
                ck.bad(
                    path_of(p, param.name),
                    format!("{} needs {} = [...]", service.key, param.name),
                );
            }
            continue;
        };
        for (i, value) in values.iter_mut().enumerate() {
            let at = || {
                let mut at = path_of(p, param.name);
                at.push(i.to_string());
                at
            };
            if !param.values.is_empty() && !param.values.contains(&value.as_str()) {
                ck.bad(
                    at(),
                    format!(
                        "{value:?} is not one of {}'s {}: {}",
                        service.key,
                        param.name,
                        param.values.join(", ")
                    ),
                );
            } else if param.kind == "hosts" {
                match normalize_host(value) {
                    Ok(host) => *value = host,
                    Err(why) => ck.bad(at(), why),
                }
            }
        }
        decl.params.insert(param.name.to_string(), values);
    }
    (ck.problems.len() == before).then_some(decl)
}

/// `[load] on`, `eager`, `memory`.
fn load(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    let Some(load) = ck.table(t, &[], "load") else {
        return;
    };
    let at = path!["load"];
    ck.only(load, &at, &["on", "eager", "memory"]);
    let on = ck.strings(load, &at, "on", false).unwrap_or_default();
    for (i, trigger) in on.iter().enumerate() {
        let p = path!["load", "on", i.to_string()];
        match trigger.split_once(':') {
            Some((kind, value)) if TRIGGERS.contains(&kind) && !value.is_empty() => {
                if let Some(why) = trigger_problem(kind, value, m) {
                    ck.bad(p, format!("{trigger}: {why}"));
                }
            }
            _ => ck.bad(
                p,
                format!(
                    "{trigger:?} is not a trigger: kind:value, the kind one of {}",
                    TRIGGERS.join(", ")
                ),
            ),
        }
    }
    m.load.on = on;
    m.load.eager |= ck.boolean(load, &at, "eager").unwrap_or(false);
    if let Some(v) = load.get("memory") {
        match parse_size(v) {
            Ok(bytes) if bytes > 0 && bytes <= MAX_MEMORY => m.load.memory = Some(bytes),
            Ok(_) => ck.bad(path_of(&at, "memory"), "memory is at most \"256MB\""),
            Err(why) => ck.bad(path_of(&at, "memory"), why),
        }
    }
    // Schema 2's flag, for the code that reads it: not loaded at start.
    m.load.lazy = !m.load.eager;
}

/// What is wrong with trigger `kind:value` (its kind known, its value not
/// empty), by the rules the server's lazy loader (`h7_api::rt::lazy`)
/// keeps: the server drops a plugin whose trigger breaks one.
fn trigger_problem(kind: &str, value: &str, m: &Manifest) -> Option<String> {
    match kind {
        "command" if value.starts_with('/') => Some(format!(
            "name the command without its /, as command:{}",
            value.trim_start_matches('/')
        )),
        "command" if !m.commands.contains_key(value) => {
            Some(format!("/{value} is not declared in [commands.{value}]"))
        }
        "file" if value.contains(['/', '\\', ':']) || value == ".." || value == "." => {
            Some("a file trigger is a name at the folder's root (one level)".to_string())
        }
        "folder" if value.split(['/', '\\']).any(|part| part == "..") => {
            Some("a folder glob may not hold ..".to_string())
        }
        "folder" if value.trim_end_matches(['/', '\\']).is_empty() => {
            Some("a folder glob needs a name or path".to_string())
        }
        "key" => {
            let action = (value.strip_prefix(m.name.as_str()))
                .and_then(|rest| rest.strip_prefix('.'))
                .filter(|action| !action.is_empty());
            match action {
                None => Some(format!(
                    "a key trigger names one of this plugin's actions, as key:{}.<name>",
                    m.name
                )),
                Some(action) if !m.keys.contains_key(action) => {
                    Some(format!("{action} is not declared in [keys.{action}]"))
                }
                Some(_) => None,
            }
        }
        _ => None,
    }
}

/// `[keys.<action>]`: `keys`, `description`, `mode`.
fn keys(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    let Some(keys) = ck.table(t, &[], "keys") else {
        return;
    };
    for (action, v) in keys {
        let p = path!["keys", action];
        if !super::command_name(action) {
            ck.bad(
                p.clone(),
                format!("{action:?} is not an action name: lowercase letters, digits, - and _"),
            );
        }
        let Some(k) = v.as_table() else {
            ck.bad(
                p,
                "a key map is a table: [keys.<action>] keys = \"ctrl+b\", description = \"...\"",
            );
            continue;
        };
        ck.only(k, &p, &["keys", "description", "mode"]);
        let description = ck.required_string(k, &p, "description").unwrap_or_default();
        let bound = if k.contains_key("keys") {
            ck.strings(k, &p, "keys", true).unwrap_or_default()
        } else {
            ck.bad(path_of(&p, "keys"), "keys is required: keys = \"ctrl+b\"");
            Vec::new()
        };
        if bound.iter().any(|key| key.trim().is_empty()) {
            ck.bad(path_of(&p, "keys"), "a key cannot be empty");
        }
        let mode = ck.string(k, &p, "mode");
        if let Some(mode) = &mode
            && !MODES.contains(&mode.as_str())
        {
            ck.bad(
                path_of(&p, "mode"),
                format!("mode {mode:?} is one of {}", MODES.join(", ")),
            );
        }
        m.keys.insert(
            action.clone(),
            KeyDecl {
                description,
                after_ms: None,
                keys: bound,
                mode,
            },
        );
    }
}
