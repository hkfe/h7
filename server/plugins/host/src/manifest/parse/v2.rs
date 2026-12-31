//! Schema 2, read strictly.

use std::collections::{BTreeMap, BTreeSet};

use toml::{Table, Value};

use super::ck::{Ck, path_of};
use super::names::{command_name, event_name, program_name, relative_glob, setting_key};
use super::setting::parse_setting;
use super::{blank, check_name};
use crate::manifest::hosts::{normalize_host, parse_size};
use crate::manifest::problem::{Severity, api2_error, valid_local_code};
use crate::manifest::{
    ArgDecl, Conflict, Decl, Dep, EventDecl, Exports, KeyDecl, Listed, Manifest, Storage,
    interface_name, services as registry, valid_name,
};

pub(super) const QUOTA_DEFAULT: u64 = 1 << 20;
pub(super) const QUOTA_MAX: u64 = 64 << 20;
const LOG_QUOTA_DEFAULT: u64 = 16 << 20;
const LOG_QUOTA_MAX: u64 = 256 << 20;

pub(super) const TOP: &[&str] = &[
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
    "h7",
    "dependencies",
    "conflicts",
    "permissions",
    "load",
    "commands",
    "keys",
    "settings",
    "errors",
    "exports",
    "storage",
    "events",
];

pub(super) fn v2(ck: &mut Ck<'_>) -> Option<Manifest> {
    let t = &ck.doc.table;
    ck.only(t, &[], TOP);
    let name = check_name(ck, false);
    let mut m = blank(name.clone().unwrap_or_default());
    m.schema = 2;
    header(ck, t, &mut m);

    // [h7]
    match ck.table(t, &[], "h7") {
        Some(h7) => {
            let at = path!["h7"];
            ck.only(h7, &at, &["api", "min"]);
            if let Some(api) = ck.required_string(h7, &at, "api") {
                m.h7.api = ck.req(&api, path!["h7", "api"]).unwrap_or(m.h7.api);
            }
            m.h7.min = ck.version(h7, &at, "min");
        }
        None if !t.contains_key("h7") => ck.bad(
            path!["h7"],
            "[h7] api is required: the plugin API range, such as \"^1.0\"",
        ),
        None => {}
    }

    // [dependencies], [conflicts]
    relations(ck, t, &mut m, name.as_deref(), false);

    // [permissions]
    if let Some(perms) = ck.table(t, &[], "permissions") {
        let allowed: Vec<&str> = registry::keys().collect();
        ck.only(perms, &["permissions".to_string()], &allowed);
        for (perm, v) in perms
            .iter()
            .filter(|(k, _)| registry::with_reason().any(|r| r == k.as_str()))
        {
            let p = path!["permissions", perm];
            match v {
                Value::String(why) if !why.trim().is_empty() => {
                    m.permissions.simple.insert(perm.clone(), Some(why.clone()));
                }
                Value::Boolean(true) => {
                    m.permissions.simple.insert(perm.clone(), None);
                }
                _ => ck.bad(p, format!("{perm} is the reason the plugin needs it (text), or true; leave it out to not ask for it")),
            }
        }
        m.permissions.run = listed(ck, perms, "run", "programs", |program| {
            if !program_name(program) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                Err(format!(
                    "{program:?} must be a program name, such as \"git\""
                ))
            } else {
                Ok(program.to_string())
            }
        });
        m.permissions.network = listed(ck, perms, "network", "hosts", normalize_host);
    }

    // [load]
    if let Some(load) = ck.table(t, &[], "load") {
        let at = path!["load"];
        ck.only(load, &at, &["lazy", "events", "files"]);
        m.load.lazy = ck.boolean(load, &at, "lazy").unwrap_or(false);
        m.load.events = ck.strings(load, &at, "events", false).unwrap_or_default();
        m.load.files = ck.strings(load, &at, "files", false).unwrap_or_default();
        for (i, event) in m.load.events.clone().iter().enumerate() {
            if event.is_empty() || event.contains('*') {
                ck.bad(
                    path!["load", "events", i.to_string()],
                    format!("{event:?}: name each event kind; \"*\" is not allowed"),
                );
            }
        }
        for (i, glob) in m.load.files.clone().iter().enumerate() {
            if !relative_glob(glob) {
                ck.bad(
                    path!["load", "files", i.to_string()],
                    format!("{glob:?} must be a pattern relative to the folder's root"),
                );
            }
        }
        if m.load.lazy
            && let Some(hook) = (registry::SERVICES.iter())
                .filter(|s| s.hook)
                .map(|s| s.key)
                .find(|h| m.permissions.simple.contains_key(*h))
        {
            ck.bad(
                at.iter().cloned().chain(["lazy".to_string()]).collect(),
                format!("a plugin with the {hook} permission loads eagerly; remove lazy = true"),
            );
        }
    }

    // [commands], [keys]
    commands(ck, t, &mut m, false);
    if let Some(keys) = ck.table(t, &[], "keys") {
        for (key, v) in keys {
            let p = path!["keys", key];
            if key.trim().is_empty() {
                ck.bad(p.clone(), "a key cannot be empty");
            }
            match v.as_table() {
                Some(k) => {
                    ck.only(k, &p, &["description", "after_ms"]);
                    let description = ck.required_string(k, &p, "description").unwrap_or_default();
                    let after_ms = ck.integer(k, &p, "after_ms").and_then(|n| {
                        let ok = u64::try_from(n).ok();
                        if ok.is_none() {
                            ck.bad(path_of(&p, "after_ms"), "after_ms must be 0 or more");
                        }
                        ok
                    });
                    m.keys.insert(
                        key.clone(),
                        KeyDecl {
                            description,
                            after_ms,
                            keys: Vec::new(),
                            mode: None,
                        },
                    );
                }
                None => ck.bad(
                    p,
                    "a key is a table: [keys.\"ctrl+b\"] description = \"...\"",
                ),
            }
        }
    }

    // [settings]
    let network = m
        .permissions
        .network
        .as_ref()
        .map(|n| n.items.clone())
        .unwrap_or_default();
    settings(ck, t, &mut m, &network, false);

    // [errors]
    errors(ck, t, &mut m, false);
    // [exports]
    if let Some(exports) = ck.table(t, &[], "exports") {
        let at = path!["exports"];
        ck.only(exports, &at, &["provides", "uses"]);
        let mut out = Exports::default();
        if let Some(provides) = ck.table(exports, &at, "provides") {
            for (iface, v) in provides {
                let p = path!["exports", "provides", iface];
                if !interface_name(iface) {
                    ck.bad(
                        p.clone(),
                        format!("{iface:?} is not an interface name such as git.status"),
                    );
                }
                match v.as_str().map(semver::Version::parse) {
                    Some(Ok(version)) => {
                        out.provides.insert(iface.clone(), version);
                    }
                    _ => ck.bad(p, format!("{iface}: provides a version such as \"1.3.0\"")),
                }
            }
        }
        if let Some(uses) = ck.table(exports, &at, "uses") {
            for (iface, v) in uses {
                let p = path!["exports", "uses", iface];
                if !interface_name(iface) {
                    ck.bad(
                        p.clone(),
                        format!("{iface:?} is not an interface name such as git.status"),
                    );
                }
                match v.as_str() {
                    Some(r) => {
                        if let Some(req) = ck.req(r, p) {
                            out.uses.insert(iface.clone(), req);
                        }
                    }
                    None => ck.bad(p, format!("{iface}: uses a version range such as \"^1\"")),
                }
            }
        }
        m.exports = Some(out);
    }

    // [storage]
    if let Some(storage) = ck.table(t, &[], "storage") {
        let at = path!["storage"];
        ck.only(storage, &at, &["quota", "files", "log_quota"]);
        let size = |ck: &mut Ck<'_>, key: &str, default: u64, max: u64| match storage.get(key) {
            None => default,
            Some(v) => match parse_size(v) {
                Ok(n) if n <= max => n,
                Ok(_) => {
                    ck.bad(
                        path_of(&at, key),
                        format!("{key} is more than the largest allowed, {} MiB", max >> 20),
                    );
                    default
                }
                Err(e) => {
                    ck.bad(path_of(&at, key), format!("{key}: {e}"));
                    default
                }
            },
        };
        let quota = size(ck, "quota", QUOTA_DEFAULT, QUOTA_MAX);
        let log_quota = size(ck, "log_quota", LOG_QUOTA_DEFAULT, LOG_QUOTA_MAX);
        let files = ck.boolean(storage, &at, "files").unwrap_or(false);
        m.storage = Some(Storage {
            quota,
            files,
            log_quota,
            stores: BTreeMap::new(),
        });
    }

    // [events]
    if let Some(events) = ck.table(t, &[], "events") {
        for (event, v) in events {
            let p = path!["events", event];
            if !event_name(event) {
                ck.bad(p.clone(), format!("{event:?} is not an event name"));
            }
            match v.as_table() {
                Some(e) => {
                    ck.only(e, &p, &["doc", "payload"]);
                    let decl = EventDecl {
                        doc: ck.string(e, &p, "doc"),
                        payload: ck.string(e, &p, "payload"),
                    };
                    m.events.insert(event.clone(), decl);
                }
                None => ck.bad(p, "an event is a table: [events.<name>] doc = \"...\""),
            }
        }
    }

    name.map(|_| m)
}

/// `run` or `network`: `{ <items> = [...], why = "..." }`.
pub(super) fn listed(
    ck: &mut Ck<'_>,
    perms: &Table,
    key: &str,
    items: &str,
    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
    check: impl Fn(&str) -> Result<String, String>,
) -> Option<Listed> {
    let at = path!["permissions"];
    let table = ck.table(perms, &at, key)?;
    let p = path!["permissions", key];
    ck.only(table, &p, &[items, "why"]);
    let why = ck.string(table, &p, "why").filter(|w| !w.trim().is_empty());
    let list = match ck.strings(table, &p, items, false) {
        Some(list) => list,
        None if !table.contains_key(items) => {
            ck.bad(path_of(&p, items), format!("{key} needs {items} = [...]"));
            return None;
        }
        None => return None,
    };
    if list.is_empty() {
        ck.bad(path_of(&p, items), format!("{key} lists no {items}"));
        return None;
    }
    let mut out = Vec::new();
    for item in &list {
        match check(item) {
            Ok(item) if !out.contains(&item) => out.push(item),
            Ok(_) => {}
            Err(e) => {
                ck.bad(path_of(&p, items), e);
                return None;
            }
        }
    }
    Some(Listed { items: out, why })
}

/// The header: version, description, authors and the other plain keys.
pub(super) fn header(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest) {
    if !t.contains_key("version") {
        ck.bad(path!["version"], "version is required");
    }
    m.version = ck
        .version(t, &[], "version")
        .unwrap_or_else(|| m.version.clone());
    m.description = ck
        .required_string(t, &[], "description")
        .unwrap_or_default();
    m.authors = ck.strings(t, &[], "authors", false).unwrap_or_default();
    m.license = ck.string(t, &[], "license");
    m.repository = ck.string(t, &[], "repository");
    m.keywords = ck.strings(t, &[], "keywords", false).unwrap_or_default();
    m.changelog = ck.string(t, &[], "changelog");
    if let Some(c) = &m.changelog
        && (c.is_empty() || c.contains("..") || c.starts_with(['/', '\\']) || c.contains(':'))
    {
        ck.bad(
            path!["changelog"],
            format!("changelog {c:?} must be a file inside the plugin's folder"),
        );
    }
    m.default = ck.boolean(t, &[], "default").unwrap_or(false);
}

/// `[dependencies]` and `[conflicts]`. In schema 3 (`v3`), `x-` keys are
/// free and declare nothing.
pub(super) fn relations(
    ck: &mut Ck<'_>,
    t: &Table,
    m: &mut Manifest,
    name: Option<&str>,
    v3: bool,
) {
    if let Some(deps) = ck.table(t, &[], "dependencies") {
        for (dep, v) in deps {
            if v3 && dep.starts_with("x-") {
                continue;
            }
            let p = path!["dependencies", dep];
            if !valid_name(dep) {
                ck.bad(p.clone(), format!("{dep:?} is not a plugin name"));
            }
            if name == Some(dep.as_str()) {
                ck.bad(p.clone(), "a plugin cannot depend on itself");
            }
            let (req, optional) = match v {
                Value::String(s) => (Some(s.clone()), false),
                Value::Table(d) => {
                    ck.only(d, &p, &["version", "optional"]);
                    let req = ck.required_string(d, &p, "version");
                    (req, ck.boolean(d, &p, "optional").unwrap_or(false))
                }
                _ => {
                    ck.bad(p.clone(), "a dependency is a version range, or { version = \"...\", optional = true }");
                    (None, false)
                }
            };
            let req_path = if v.is_table() {
                path_of(&p, "version")
            } else {
                p.clone()
            };
            if let Some(req) = req.and_then(|r| ck.req(&r, req_path)) {
                m.dependencies.insert(dep.clone(), Dep { req, optional });
            }
        }
    }
    if let Some(conflicts) = ck.table(t, &[], "conflicts") {
        for (other, v) in conflicts {
            if v3 && other.starts_with("x-") {
                continue;
            }
            let p = path!["conflicts", other];
            if !valid_name(other) {
                ck.bad(p.clone(), format!("{other:?} is not a plugin name"));
            }
            if m.dependencies.contains_key(other) {
                ck.bad(
                    p.clone(),
                    format!("{other} is both a dependency and a conflict"),
                );
            }
            let (req, reason) = match v {
                Value::String(s) => (Some(s.clone()), None),
                Value::Table(c) => {
                    ck.only(c, &p, &["version", "reason"]);
                    let req = Some(
                        ck.string(c, &p, "version")
                            .unwrap_or_else(|| "*".to_string()),
                    );
                    (req, ck.string(c, &p, "reason"))
                }
                _ => {
                    ck.bad(
                        p.clone(),
                        "a conflict is a version range, or { version = \"...\", reason = \"...\" }",
                    );
                    (None, None)
                }
            };
            let req_path = if v.is_table() {
                path_of(&p, "version")
            } else {
                p.clone()
            };
            if let Some(req) = req.and_then(|r| ck.req(&r, req_path)) {
                m.conflicts.insert(other.clone(), Conflict { req, reason });
            }
        }
    }
}

/// `[commands]`. In schema 3 (`v3`), `x-` keys are free and declare nothing.
pub(super) fn commands(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest, v3: bool) {
    if let Some(commands) = ck.table(t, &[], "commands") {
        for (cmd, v) in commands {
            if v3 && cmd.starts_with("x-") {
                continue;
            }
            let p = path!["commands", cmd];
            if !command_name(cmd) {
                ck.bad(
                    p.clone(),
                    format!("/{cmd} is not a command name: lowercase letters, digits, - and _"),
                );
            }
            match v.as_table() {
                Some(c) => {
                    // Schema 3 also takes `usage` and `needs_thread`
                    // (contract spec 6.5), and `category`, `aliases`,
                    // `hidden` and `args` (plugin API v3 10.1).
                    let keys: &[&str] = if v3 {
                        &[
                            "description",
                            "usage",
                            "needs_thread",
                            "category",
                            "aliases",
                            "hidden",
                            "args",
                        ]
                    } else {
                        &["description"]
                    };
                    ck.only(c, &p, keys);
                    let description = ck.required_string(c, &p, "description").unwrap_or_default();
                    let usage = if v3 { ck.string(c, &p, "usage") } else { None };
                    if let Some(u) = &usage
                        && !usage_of(cmd, u)
                    {
                        ck.bad(
                            path!["commands", cmd, "usage"],
                            format!("usage starts with /{cmd}, then its arguments: {u:?}"),
                        );
                    }
                    let needs_thread = if v3 {
                        ck.boolean(c, &p, "needs_thread")
                    } else {
                        None
                    };
                    let decl = if v3 {
                        Decl {
                            description,
                            usage,
                            needs_thread,
                            category: ck.string(c, &p, "category"),
                            aliases: aliases(ck, c, cmd),
                            hidden: ck.boolean(c, &p, "hidden"),
                            args: args(ck, c, cmd),
                        }
                    } else {
                        Decl {
                            description,
                            usage,
                            needs_thread,
                            category: None,
                            aliases: Vec::new(),
                            hidden: None,
                            args: Vec::new(),
                        }
                    };
                    m.commands.insert(cmd.clone(), decl);
                }
                None => ck.bad(
                    p,
                    "a command is a table: [commands.<name>] description = \"...\"",
                ),
            }
        }
        own_aliases(ck, m);
    }
}

/// One name runs one of a plugin's commands: an alias is not another
/// command's name, nor another command's alias.
fn own_aliases(ck: &mut Ck<'_>, m: &Manifest) {
    let mut taken: BTreeMap<&str, &str> = BTreeMap::new();
    for (cmd, decl) in &m.commands {
        for (i, alias) in decl.aliases.iter().enumerate() {
            let at = path!["commands", cmd, "aliases", i.to_string()];
            if m.commands.contains_key(alias) {
                ck.bad(at, format!("{alias:?} is already the name of /{alias}"));
            } else if let Some(other) = taken.insert(alias, cmd) {
                ck.bad(at, format!("{alias:?} is already an alias of /{other}"));
            }
        }
    }
}

/// The argument kinds a command declares (plugin API v3 10.1).
const ARG_KINDS: &[&str] = &["text", "choice", "thread", "path", "model", "option"];

/// `aliases` of command `cmd`: command names, none of them `cmd` itself,
/// each once. Two commands of one plugin cannot share a name: that is
/// checked once every command is read.
fn aliases(ck: &mut Ck<'_>, c: &Table, cmd: &str) -> Vec<String> {
    let p = path!["commands", cmd];
    let Some(list) = ck.strings(c, &p, "aliases", false) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for (i, alias) in list.into_iter().enumerate() {
        let at = path!["commands", cmd, "aliases", i.to_string()];
        if !command_name(&alias) {
            ck.bad(
                at,
                format!("{alias:?} is not a command name: lowercase letters, digits, - and _"),
            );
        } else if alias == cmd {
            ck.bad(at, format!("/{cmd} is its own name, not an alias"));
        } else if out.contains(&alias) {
            ck.bad(at, format!("{alias:?} is listed twice"));
        } else {
            out.push(alias);
        }
    }
    out
}

/// `[commands.<cmd>.args.<arg>]`, in file order: `kind` (text when unset),
/// `required`, `complete` and `doc`. Only a choice completes through the
/// plugin; thread, path, model and option complete in the client.
fn args(ck: &mut Ck<'_>, c: &Table, cmd: &str) -> Vec<ArgDecl> {
    let p = path!["commands", cmd];
    let Some(table) = ck.table(c, &p, "args") else {
        return Vec::new();
    };
    let mut names: Vec<&String> = table.keys().collect();
    names.sort_by_key(|a| {
        let at = [
            "commands".to_string(),
            cmd.to_string(),
            "args".to_string(),
            (*a).clone(),
        ];
        ck.doc.offset(&at)
    });
    let mut out = Vec::new();
    for name in names {
        let at = path!["commands", cmd, "args", name];
        if !setting_key(name) {
            ck.bad(
                at.clone(),
                format!("{name:?} is not an argument name: lowercase letters, digits and _, starting with a letter"),
            );
            continue;
        }
        let Some(a) = table.get(name).and_then(Value::as_table) else {
            ck.bad(
                at,
                "an argument is a table: [commands.<name>.args.<arg>] kind = \"text\"",
            );
            continue;
        };
        ck.only(a, &at, &["kind", "required", "complete", "doc"]);
        let kind = ck.string(a, &at, "kind").unwrap_or_else(|| "text".into());
        if !ARG_KINDS.contains(&kind.as_str()) {
            ck.bad(
                path_of(&at, "kind"),
                format!("kind is one of {}, got {kind:?}", ARG_KINDS.join(", ")),
            );
            continue;
        }
        let complete = ck.boolean(a, &at, "complete").unwrap_or(false);
        if complete && kind != "choice" {
            ck.bad(
                path_of(&at, "complete"),
                format!(
                    "only a choice completes through the plugin; a {kind} completes in the client"
                ),
            );
        }
        out.push(ArgDecl {
            name: name.clone(),
            kind,
            required: ck.boolean(a, &at, "required").unwrap_or(false),
            complete,
            doc: ck.string(a, &at, "doc"),
        });
    }
    // A required argument after an optional one could never be typed alone.
    if let Some(i) = out.iter().position(|a| !a.required)
        && let Some(late) = out[i..].iter().find(|a| a.required)
    {
        ck.bad(
            path!["commands", cmd, "args", late.name.as_str(), "required"],
            format!(
                "{:?} is required but comes after the optional {:?}",
                late.name, out[i].name
            ),
        );
    }
    out
}

/// Whether `usage` is command `cmd`'s: `/<cmd>`, then nothing or its
/// arguments after a space.
fn usage_of(cmd: &str, usage: &str) -> bool {
    usage
        .strip_prefix('/')
        .and_then(|u| u.strip_prefix(cmd))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

/// `[settings]`, in file order. `network`: the hosts a secret may go to.
/// In schema 3 (`v3`), `x-` keys are free and declare nothing.
pub(super) fn settings(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest, network: &[String], v3: bool) {
    if let Some(settings) = ck.table(t, &[], "settings") {
        let mut keys: Vec<&String> = (settings.keys())
            .filter(|k| !(v3 && k.starts_with("x-")))
            .collect();
        keys.sort_by_key(|k| ck.doc.offset(&["settings".to_string(), (*k).clone()]));
        for key in keys {
            let p = path!["settings", key];
            if !setting_key(key) {
                ck.bad(p.clone(), format!("{key:?} is not a setting name: lowercase letters, digits and _, starting with a letter"));
            }
            match settings.get(key).and_then(Value::as_table) {
                Some(s) => {
                    if let Some(setting) = parse_setting(ck, key, s, &p, network, v3) {
                        m.settings.push(setting);
                    }
                }
                None => ck.bad(p, "a setting is a table: [settings.<key>] type = \"...\""),
            }
        }
        let mut seen = BTreeSet::new();
        for s in &m.settings {
            seen.insert(s.key.clone());
        }
        for s in &m.settings {
            if let Some(old) = &s.renamed_from
                && seen.contains(old)
            {
                ck.bad(
                    path!["settings", s.key.as_str(), "renamed_from"],
                    format!("{old} is still a setting of its own"),
                );
            }
        }
    }
}

/// `[errors]` in plugin API 2 (`level`, `message`, `help`), read as
/// `plugin migrate` writes it ([`api2_error`]). In schema 3 (`v3`), `x-`
/// keys are free and declare nothing.
pub(super) fn errors(ck: &mut Ck<'_>, t: &Table, m: &mut Manifest, v3: bool) {
    if let Some(errors) = ck.table(t, &[], "errors") {
        for (code, v) in errors {
            if v3 && code.starts_with("x-") {
                continue;
            }
            let p = path!["errors", code];
            if !valid_local_code(code) {
                ck.bad(
                    p.clone(),
                    format!("{code:?} is not an error code: lowercase letters, digits and _"),
                );
                continue;
            }
            match v.as_table() {
                Some(e) => {
                    ck.only(e, &p, &["level", "message", "help"]);
                    let level = match ck.string(e, &p, "level") {
                        None => Severity::Error,
                        Some(l) => (Severity::parse(&l))
                            .filter(|s| *s != Severity::Fatal)
                            .unwrap_or_else(|| {
                                ck.bad(
                                    path_of(&p, "level"),
                                    format!("level {l:?} must be info, warn or error"),
                                );
                                Severity::Error
                            }),
                    };
                    let message = ck.required_string(e, &p, "message").unwrap_or_default();
                    let help = ck.string(e, &p, "help").unwrap_or_default();
                    m.errors
                        .insert(code.clone(), api2_error(level, &message, &help));
                }
                None => ck.bad(p, "an error is a table: [errors.<code>] message = \"...\""),
            }
        }
    }
}
