//! A v1 `plugin.toml` (schema 1 or 2) written as schema 3: `[services]`
//! from the permissions and the API calls found, the commands and keys
//! the code declares, the settings and other keys carried over. The
//! result is parsed before it is returned.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use toml::{Table, Value};

use super::luau::{Found, SERVICES, TODO, signal};

/// Top-level keys this module reads and writes itself; every other key
/// of the v1 manifest is carried over as it was.
const HANDLED: &[&str] = &[
    "schema",
    "name",
    "version",
    "description",
    "authors",
    "author",
    "license",
    "repository",
    "keywords",
    "default",
    "h7",
    "min_h7",
    "requires",
    "dependencies",
    "permissions",
    "run",
    "load",
    "commands",
    "keys",
    "events",
    "exports",
    // v2 keeps it in CHANGELOG.md (§13.1).
    "changelog",
];

/// The top-level keys schema 3 knows (h7-manifest's parse/v3.rs).
const SCHEMA_3: &[&str] = &[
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

/// [`rewrite_source`] for a v1 manifest with no text: the tables carried
/// over are written in key order.
#[cfg(test)]
pub fn rewrite(table: &Table, found: &Found) -> Result<String, String> {
    rewrite_source(table, None, found)
}

/// The schema 3 manifest from the v1 one, `table`, parsed from `source`.
/// The error says why the result would not be valid TOML; nothing is
/// written then.
pub fn rewrite_source(
    table: &Table,
    source: Option<&str>,
    found: &Found,
) -> Result<String, String> {
    let mut out = String::from("schema = 3\n");
    let str_of = |key: &str| table.get(key).and_then(Value::as_str);
    let mut todos: Vec<String> = Vec::new();

    if let Some(v) = table.get("name") {
        let _ = writeln!(out, "name = {v}");
    }
    let version = str_of("version").map_or_else(|| "0.1.0".to_string(), bump);
    if let Some(old) = str_of("version") {
        // A breaking bump: ranges written for the old version refuse it.
        let _ = writeln!(
            out,
            "# {TODO} the version went from {old} to {version} (a breaking change): plugins that depend on this one with a range for {old} must widen it; check the ranges under [dependencies] too"
        );
    }
    let _ = writeln!(out, "version = {}", Value::from(version.as_str()));
    match table.get("description") {
        Some(v) => {
            let _ = writeln!(out, "description = {v}");
        }
        None => {
            // Schema 3 requires it.
            let _ = writeln!(
                out,
                "# {TODO} say in one line what the plugin does\ndescription = \"\""
            );
        }
    }
    match (table.get("authors"), str_of("author")) {
        (Some(v), _) => {
            let _ = writeln!(out, "authors = {v}");
        }
        (None, Some(a)) => {
            let _ = writeln!(out, "authors = {}", Value::Array(vec![Value::from(a)]));
        }
        (None, None) => {}
    }
    for key in ["license", "repository"] {
        if let Some(v) = table.get(key) {
            let _ = writeln!(out, "{key} = {v}");
        }
    }
    if let Some(v) = table.get("keywords") {
        let _ = writeln!(out, "keywords = {v}");
    }
    if let Some(v) = table.get("default") {
        let _ = writeln!(out, "default = {v}");
    }
    if let Some(Value::Table(events)) = table.get("events") {
        let names: Vec<&str> = events.keys().map(String::as_str).collect();
        todos.push(format!(
            "schema 3 has no [events] (v1 published {}): share values and functions through [exports] and Plugins:Export",
            names.join(", ")
        ));
    }
    // The other keys: plain values here, tables at the end.
    let mut kept = Table::new();
    for (k, v) in table {
        if HANDLED.contains(&k.as_str()) {
            continue;
        }
        if !SCHEMA_3.contains(&k.as_str()) && !k.starts_with("x-") {
            todos.push(format!(
                "schema 3 has no key {}: move it or drop it",
                key(k)
            ));
        }
        if is_table(v) {
            kept.insert(k.clone(), v.clone());
        } else {
            let _ = writeln!(out, "{} = {v}", key(k));
        }
    }
    for todo in todos {
        let _ = writeln!(out, "# {TODO} {todo}");
    }

    // Schema 2's [storage] files and log_quota are gone: Fs writes $data
    // under [services], and Log keeps its own limit.
    let mut writes_data = false;
    if let Some(Value::Table(storage)) = kept.get_mut("storage") {
        writes_data = storage.remove("files").as_ref().and_then(Value::as_bool) == Some(true);
        storage.remove("log_quota");
        if storage.is_empty() {
            kept.remove("storage");
        }
    }

    out.push_str("\n[h7]\nmin = \"0.5.0\"\n");
    services(&mut out, table, found, writes_data);

    let mut dependencies: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(Value::Array(requires)) = table.get("requires") {
        for r in requires.iter().filter_map(Value::as_str) {
            dependencies.insert(r.to_string(), Value::from("*"));
        }
    }
    if let Some(Value::Table(deps)) = table.get("dependencies") {
        for (k, v) in deps {
            dependencies.insert(k.clone(), v.clone());
        }
    }
    for d in &found.dependencies {
        dependencies
            .entry(d.clone())
            .or_insert_with(|| Value::from("*"));
    }
    if !dependencies.is_empty() {
        out.push_str("\n[dependencies]\n");
        for (k, v) in &dependencies {
            let _ = writeln!(out, "{} = {v}", key(k));
        }
    }

    exports(&mut out, table, found.exports);
    load(&mut out, table, found);

    let mut commands: BTreeMap<String, String> = found.commands.clone();
    if let Some(Value::Table(declared)) = table.get("commands") {
        for (name, v) in declared {
            if let Some(d) = v.get("description").and_then(Value::as_str) {
                commands.insert(name.clone(), d.to_string());
            }
        }
    }
    for (name, description) in &commands {
        let _ = write!(
            out,
            "\n[commands.{}]\ndescription = {}\n",
            key(name),
            Value::from(description.as_str())
        );
    }
    for (action, (keys, description)) in &found.keys {
        let _ = write!(
            out,
            "\n[keys.{}]\nkeys = {}\ndescription = {}\n",
            key(action),
            Value::Array(vec![Value::from(keys.as_str())]),
            Value::from(description.as_str())
        );
    }
    if found.store {
        let schema_todo = format!(
            "# {TODO} add a schema: the v1 store held any value; its v1 data (<home>/store/<name>.json) comes in through Storage:Migrate(store, 0, fn) at first load\n"
        );
        match kept.get_mut("storage") {
            Some(Value::Table(storage)) => {
                let stores = storage
                    .entry("stores")
                    .or_insert_with(|| Value::Table(Table::new()));
                if let Value::Table(stores) = stores
                    && !stores.contains_key("default")
                {
                    let mut default = Table::new();
                    default.insert("scope".into(), Value::from("global"));
                    default.insert("version".into(), Value::from(1));
                    default.insert("schema".into(), Value::from("any"));
                    stores.insert("default".into(), Value::Table(default));
                    out.push('\n');
                    out.push_str(&schema_todo);
                }
            }
            _ => {
                let _ = write!(
                    out,
                    "\n[storage.stores.default]\nscope = \"global\"\nversion = 1\n{schema_todo}schema = \"any\"\n"
                );
            }
        }
    }
    if !kept.is_empty() {
        let text = carried(&kept, source)?;
        out.push('\n');
        out.push_str(&text);
        out.push('\n');
    }
    out.parse::<Table>()
        .map_err(|e| format!("the migrated plugin.toml is not valid TOML: {e}"))?;
    Ok(out)
}

/// The tables carried over, `kept`, as `source` (the v1 file) wrote
/// them: in file order, with their comments. Schema 3 shows settings in
/// file order, so a reordered `[settings]` would reorder the form. A
/// table the rewrite changed (`[storage]`), or one with no source, is
/// written afresh after the others.
fn carried(kept: &Table, source: Option<&str>) -> Result<String, String> {
    let mut out = String::new();
    let mut done: BTreeSet<&str> = BTreeSet::new();
    if let Some(doc) = source.and_then(|s| s.parse::<toml_edit::DocumentMut>().ok()) {
        for (k, _) in doc.iter() {
            let Some((k, v)) = kept.get_key_value(k) else {
                continue;
            };
            let mut one = doc.clone();
            one.retain(|key, _| key == k);
            one.set_trailing("");
            let text = one.to_string();
            let same = text
                .parse::<Table>()
                .ok()
                .is_some_and(|t| t.len() == 1 && t.get(k) == Some(v));
            if same {
                out.push_str(text.trim());
                out.push_str("\n\n");
                done.insert(k);
            }
        }
    }
    let rest: Table = (kept.iter())
        .filter(|(k, _)| !done.contains(k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if !rest.is_empty() {
        let text = toml::to_string(&rest).map_err(|e| format!("plugin.toml: {e}"))?;
        out.push_str(text.trim());
    }
    Ok(out.trim().to_string())
}

/// `[load]`: schema 2's lazy triggers as v2 `on` triggers; a plugin that
/// loaded at start stays eager, with a TODO to pick triggers.
fn load(out: &mut String, table: &Table, found: &Found) {
    let load = table.get("load").and_then(Value::as_table);
    let lazy = load
        .and_then(|l| l.get("lazy"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let schema = table.get("schema").and_then(Value::as_integer).unwrap_or(1);
    // Spec §7.3: approvals.narrow forces eager (a narrower must never be
    // missed).
    if found
        .scopes
        .get("approvals")
        .is_some_and(|s| s.contains("narrow"))
    {
        out.push_str("\n[load]\n# approvals.narrow forces eager loading: keep it\neager = true\n");
        return;
    }
    // Lasting calls are refused while a lazy plugin loads: such a plugin
    // stays eager.
    if !found.lasting.is_empty() {
        let calls = found.lasting.iter().copied().collect::<Vec<_>>().join(", ");
        let _ = write!(
            out,
            "\n[load]\n# {calls}: lasting calls, refused while a lazy plugin loads: keep eager\neager = true\n"
        );
        return;
    }
    if schema < 2 || !lazy {
        let _ = write!(
            out,
            "\n[load]\n# {TODO} the v1 plugin loaded at start: if it can wait, pick lazy triggers (on = [\"command:x\", \"event:Sessions.TurnEnded\"]) and drop eager\neager = true\n"
        );
        return;
    }
    let strings = |key: &str| -> Vec<String> {
        load.and_then(|l| l.get(key))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    };
    let name = table.get("name").and_then(Value::as_str).unwrap_or("");
    let mut on: Vec<String> = Vec::new();
    let mut todos: Vec<String> = Vec::new();
    let mut commands: BTreeSet<&String> = found.commands.keys().collect();
    if let Some(Value::Table(declared)) = table.get("commands") {
        commands.extend(declared.keys());
    }
    on.extend(commands.iter().map(|c| format!("command:{c}")));
    on.extend(found.keys.keys().map(|k| format!("key:{name}.{k}")));
    for event in strings("events") {
        match signal(&event) {
            Some((service, signal)) => on.push(format!("event:{service}.{signal}")),
            None => todos.push(format!(
                "the v1 lazy event \"{event}\" has no v2 signal: pick a trigger"
            )),
        }
    }
    for file in strings("files") {
        let (trigger, todo) = file_trigger(&file);
        on.extend(trigger.map(|t| format!("file:{t}")));
        todos.extend(todo);
    }
    // Schema 2 [keys."ctrl+b"] loaded the plugin on that key. A key the
    // code maps (h7.key) has its trigger; one bound with a computed
    // h7.key does not.
    if let Some(Value::Table(declared)) = table.get("keys") {
        for combo in declared.keys() {
            if !found.keys.values().any(|(k, _)| k == combo) {
                todos.push(format!(
                    "the v1 key \"{combo}\" loaded the plugin: add \"key:{name}.<action>\" for the action it maps"
                ));
            }
        }
    }
    let mut seen = BTreeSet::new();
    on.retain(|t| seen.insert(t.clone()));
    if on.is_empty() && todos.is_empty() {
        todos.push(
            "no v1 trigger carried over, so nothing loads the plugin: add triggers to on, or set eager = true"
                .into(),
        );
    }
    out.push_str("\n[load]\n");
    for todo in todos {
        let _ = writeln!(out, "# {TODO} {todo}");
    }
    let list = Value::Array(on.into_iter().map(Value::from).collect());
    let _ = write!(out, "on = {list}\neager = false\n");
}

/// Whether `name` is a schema 3 `file:` trigger: a name or pattern at the
/// folder's root (no `/`, `\` or `**`).
fn root_file(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.contains("**")
}

/// A v1 lazy `files` entry as a `file:` trigger, and a TODO when its
/// meaning changes or it has none.
fn file_trigger(file: &str) -> (Option<String>, Option<String>) {
    if root_file(file) {
        return (Some(file.to_string()), None);
    }
    let mut rest = file.replace('\\', "/");
    while let Some(r) = rest.strip_prefix("./").or_else(|| rest.strip_prefix("**/")) {
        rest = r.to_string();
    }
    if root_file(&rest) {
        let todo = format!(
            "the v1 lazy file \"{file}\" is \"file:{rest}\" now, which matches at the folder's root only"
        );
        (Some(rest), Some(todo))
    } else {
        let todo = format!(
            "the v1 lazy file \"{file}\" is not a name at the folder's root: pick a trigger (file:<name> or folder:<glob>)"
        );
        (None, Some(todo))
    }
}

/// Whether the v1 manifest provides interfaces (`[exports.provides]`).
pub fn provides(table: &Table) -> bool {
    table
        .get("exports")
        .and_then(|e| e.get("provides"))
        .and_then(Value::as_table)
        .is_some_and(|p| !p.is_empty())
}

/// `[exports]`: schema 2's provided interfaces become one version; what
/// it used becomes a TODO for `[dependencies]`. A v1 `init.luau` that
/// returns a value (`returns`) shared it with the plugins that required
/// this one.
fn exports(out: &mut String, table: &Table, returns: bool) {
    let empty = Table::new();
    let exports = match table.get("exports") {
        Some(Value::Table(exports)) => exports,
        _ => &empty,
    };
    let listed = |key: &str| -> Vec<(String, String)> {
        match exports.get(key) {
            Some(Value::Table(t)) => (t.iter())
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                .collect(),
            _ => Vec::new(),
        }
    };
    let (provides, uses) = (listed("provides"), listed("uses"));
    let names = |l: &[(String, String)]| -> String {
        (l.iter())
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if provides.is_empty() && returns {
        let _ = write!(
            out,
            "\n[exports]\n# {TODO} v1 init.luau returned a value for the plugins that h7.require this one: declare `export type Exports` in src/exports.luau and call Plugins:Export at load\nversion = \"1.0.0\"\n"
        );
    }
    if !provides.is_empty() {
        let triple = |v: &str| -> (u64, u64, u64) {
            let mut p = v.split('.').map(|n| n.parse::<u64>().unwrap_or(0));
            (
                p.next().unwrap_or(0),
                p.next().unwrap_or(0),
                p.next().unwrap_or(0),
            )
        };
        let version = (provides.iter())
            .map(|(_, v)| v.as_str())
            .max_by_key(|v| triple(v))
            .filter(|v| !v.is_empty())
            .unwrap_or("1.0.0");
        let _ = write!(
            out,
            "\n[exports]\n# {TODO} v1 provided {}: declare `export type Exports` in src/exports.luau and call Plugins:Export at load\nversion = {}\n",
            names(&provides),
            Value::from(version)
        );
    }
    if !uses.is_empty() {
        let _ = writeln!(
            out,
            "\n# {TODO} v1 used the interfaces {}: add the plugins that provide them under [dependencies] and read them with Plugins:Get",
            names(&uses)
        );
    }
}

/// A table, or an array of tables: written after the plain keys.
fn is_table(v: &Value) -> bool {
    match v {
        Value::Table(_) => true,
        Value::Array(items) => !items.is_empty() && items.iter().all(Value::is_table),
        _ => false,
    }
}

/// A v1 permission: its reason and the items it lists (`run`'s programs,
/// `network`'s hosts).
#[derive(Default)]
struct Permission {
    why: Option<String>,
    items: Vec<String>,
}

/// The declared permissions, as h7-lua reads them: schema 2's
/// `[permissions]` table, or schema 1's `--!` header lines only.
fn permissions(table: &Table, found: &Found) -> BTreeMap<String, Permission> {
    let strings = |v: Option<&Value>| -> Vec<String> {
        v.and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut out: BTreeMap<String, Permission> = BTreeMap::new();
    let schema = table.get("schema").and_then(Value::as_integer).unwrap_or(1);
    if schema >= 2 {
        if let Some(Value::Table(t)) = table.get("permissions") {
            for (k, v) in t {
                let p = out.entry(k.clone()).or_default();
                match v {
                    Value::String(why) => p.why = Some(why.clone()),
                    Value::Table(listed) => {
                        p.why = listed.get("why").and_then(Value::as_str).map(String::from);
                        let items = if k == "run" { "programs" } else { "hosts" };
                        p.items = strings(listed.get(items));
                    }
                    _ => {}
                }
            }
        }
        return out;
    }
    for p in found.permissions.iter().cloned() {
        out.entry(p).or_default();
    }
    let programs: BTreeSet<String> = found.programs.iter().cloned().collect();
    if let Some(run) = out.get_mut("run") {
        run.items = programs.into_iter().collect();
    }
    out
}

/// `[services]`: from the declared permissions and the services the code
/// calls.
fn services(out: &mut String, table: &Table, found: &Found, writes_data: bool) {
    let permissions = permissions(table, found);

    // service -> (scopes, why, extra parameters, TODO).
    #[derive(Default)]
    struct Entry {
        scopes: BTreeSet<&'static str>,
        why: Option<String>,
        params: Vec<(&'static str, Value)>,
        todo: Option<String>,
    }
    let mut entries: BTreeMap<&'static str, Entry> = BTreeMap::new();
    for s in &found.services {
        entries.entry(s).or_default();
    }
    for (s, scopes) in &found.scopes {
        entries.entry(s).or_default().scopes.extend(scopes);
    }
    let mut unknown = Vec::new();
    let schema = table.get("schema").and_then(Value::as_integer).unwrap_or(1);
    if schema < 2 {
        // Only what the --! lines do not list too is lost.
        let missing = |key: &str, have: &[String]| -> Vec<String> {
            let listed: Vec<&str> = match table.get(key) {
                Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
                // A schema 2 style table: v1 read none of it.
                Some(Value::Table(t)) => t.keys().map(String::as_str).collect(),
                _ => Vec::new(),
            };
            (listed.into_iter())
                .filter(|p| !have.iter().any(|h| h == p))
                .map(|p| format!("\"{p}\""))
                .collect()
        };
        let mut parts = Vec::new();
        for (key, have) in [
            ("permissions", &found.permissions),
            ("run", &found.programs),
        ] {
            let lost = missing(key, have.as_slice());
            if !lost.is_empty() {
                parts.push(format!("{key} {}", lost.join(", ")));
            }
        }
        if !parts.is_empty() {
            unknown.push(format!("v1 read a schema 1 plugin's permissions from its --! lines only, so these plugin.toml entries were not carried over: {}", parts.join("; ")));
        }
    }
    let mut programs = Vec::new();
    let mut hosts = Vec::new();
    for (p, declared) in &permissions {
        let (service, scope) = match p.as_str() {
            "model" => ("model", None),
            "presence" => ("presence", None),
            "run" => ("exec", None),
            "agents" => ("agents", Some("start")),
            "bypass" => ("sessions", Some("bypass")),
            // v1 `sessions` let a plugin drive other threads.
            "sessions" => ("sessions", Some("drive")),
            "notify" => ("notify", None),
            "history" => ("history", Some("usage")),
            "manage" => ("plugins", Some("manage")),
            "network" => ("net", None),
            "index" => {
                unknown.push("the v1 permission \"index\" (the search index) is removed in 0.5: drop the code that used it".to_string());
                continue;
            }
            other => {
                unknown.push(format!("the v1 permission \"{other}\" has no service: see the v2 API reference (Approvals for hooks)"));
                continue;
            }
        };
        match p.as_str() {
            "run" => programs.extend(declared.items.iter().cloned()),
            "network" => hosts.extend(declared.items.iter().cloned()),
            _ => {}
        }
        let entry = entries.entry(service).or_default();
        entry.scopes.extend(scope);
        // Two permissions can share a service (bypass, sessions): keep
        // both reasons.
        if let Some(reason) = &declared.why {
            entry.why = Some(match entry.why.take() {
                Some(w) if w != *reason => format!("{w}; {reason}"),
                Some(w) => w,
                None => reason.clone(),
            });
        }
    }
    for (service, scope) in [
        ("sessions", "read"),
        ("agents", "read"),
        ("history", "usage"),
    ] {
        if let Some(e) = entries.get_mut(service)
            && e.scopes.is_empty()
        {
            e.scopes.insert(scope);
        }
    }
    let list =
        |items: &[String]| Value::Array(items.iter().map(|i| Value::from(i.as_str())).collect());
    if let Some(e) = entries.get_mut("exec") {
        e.params.push(("programs", list(&programs)));
        if programs.is_empty() {
            e.todo = Some("list the programs it runs".into());
        }
    }
    if let Some(e) = entries.get_mut("net") {
        e.params.push(("hosts", list(&hosts)));
        if hosts.is_empty() {
            e.todo = Some("list the hosts it calls".into());
        }
    }
    if let Some(e) = entries.get_mut("presence") {
        e.params.push(("providers", list(&["discord".to_string()])));
    }
    if writes_data {
        entries.entry("fs").or_default();
    }
    if let Some(e) = entries.get_mut("fs") {
        if found.fs_reads {
            e.params
                .push(("read", Value::Array(vec![Value::from("$workspace")])));
            e.todo = Some("check the paths it reads ($workspace, $data, ...)".into());
        }
        if writes_data {
            // v1 [storage] files = true: its own data folder.
            e.params
                .push(("write", Value::Array(vec![Value::from("$data")])));
        }
    }

    out.push_str("\n[services]\n");
    for (key, _) in SERVICES {
        let Some(e) = entries.get(key) else {
            continue;
        };
        if let Some(todo) = &e.todo {
            let _ = writeln!(out, "# {TODO} {key}: {todo}");
        }
        // `h7 plugin check` allows at most WHY_MAX characters.
        let why = e.why.as_deref().map(|w| {
            if w.chars().count() <= WHY_MAX {
                return w.to_string();
            }
            let _ = writeln!(
                out,
                "# {TODO} {key}: the v1 reason was cut to {WHY_MAX} characters, the limit: reword it"
            );
            w.chars().take(WHY_MAX - 1).chain(['…']).collect()
        });
        if e.scopes.is_empty() && e.why.is_none() && e.params.is_empty() {
            if *key == "fs" {
                // Fs.d.luau: Join and Parent check no permission; schema 3
                // (h7-manifest parse/v3.rs) refuses an fs with no paths.
                let _ = writeln!(
                    out,
                    "# {TODO} fs: the code calls only Fs:Join or Fs:Parent, which check no permission, but schema 3 refuses fs without read or write: add the paths it needs, or drop Fs"
                );
            }
            let _ = writeln!(out, "{key} = \"^2.0\"");
            continue;
        }
        let mut parts = vec!["version = \"^2.0\"".to_string()];
        if !e.scopes.is_empty() {
            let scopes: Vec<Value> = e.scopes.iter().map(|s| Value::from(*s)).collect();
            parts.push(format!("scopes = {}", Value::Array(scopes)));
        }
        for (k, v) in &e.params {
            parts.push(format!("{k} = {v}"));
        }
        if let Some(w) = &why {
            parts.push(format!("why = {}", Value::from(w.as_str())));
        }
        let _ = writeln!(out, "{key} = {{ {} }}", parts.join(", "));
    }
    for text in unknown {
        let _ = writeln!(out, "# {TODO} {text}");
    }
}

/// The longest `why` a service may give (spec §13.2).
const WHY_MAX: usize = 200;

/// A bare key when it can be one, else quoted.
fn key(k: &str) -> String {
    if !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        k.to_string()
    } else {
        Value::from(k).to_string()
    }
}

/// The API break is a breaking change: 0.4.0 -> 0.5.0, 1.2.3 -> 2.0.0.
pub fn bump(version: &str) -> String {
    let mut parts = version
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .split('.')
        .map(|p| p.parse::<u64>().unwrap_or(0));
    let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    if major == 0 {
        format!("0.{}.0", minor + 1)
    } else {
        format!("{}.0.0", major + 1)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn found() -> Found {
        Found {
            services: ["sessions", "input", "exec"].into(),
            commands: [("hi".to_string(), "Say hi".to_string())].into(),
            dependencies: ["motion".to_string()].into(),
            permissions: vec!["run".into()],
            programs: vec!["gh".into()],
            ..Found::default()
        }
    }

    #[test]
    fn a_schema_1_manifest_becomes_schema_3() {
        let src = "name = \"demo\"\nversion = \"0.4.0\"\ndescription = \"d\"\nauthor = \"h7\"\n\
                   requires = [\"motion\"]\npermissions = [\"bypass\"]\nmin_h7 = \"0.4.0\"\ndefault = true\n";
        let table: Table = src.parse().unwrap();
        let out = rewrite(&table, &found()).unwrap();
        assert_eq!(
            out,
            "schema = 3\nname = \"demo\"\n\
             # TODO(migrate): the version went from 0.4.0 to 0.5.0 (a breaking change): plugins that depend on this one with a range for 0.4.0 must widen it; check the ranges under [dependencies] too\n\
             version = \"0.5.0\"\ndescription = \"d\"\nauthors = [\"h7\"]\ndefault = true\n\
             \n[h7]\nmin = \"0.5.0\"\n\
             \n[services]\ninput = \"^2.0\"\nsessions = { version = \"^2.0\", scopes = [\"read\"] }\n\
             exec = { version = \"^2.0\", programs = [\"gh\"] }\n\
             # TODO(migrate): v1 read a schema 1 plugin's permissions from its --! lines only, so these plugin.toml entries were not carried over: permissions \"bypass\"\n\
             \n[dependencies]\nmotion = \"*\"\n\
             \n[load]\n# TODO(migrate): the v1 plugin loaded at start: if it can wait, pick lazy triggers (on = [\"command:x\", \"event:Sessions.TurnEnded\"]) and drop eager\neager = true\n\
             \n[commands.hi]\ndescription = \"Say hi\"\n"
        );
        let parsed: Table = out.parse().unwrap();
        assert_eq!(parsed["schema"].as_integer(), Some(3));
    }

    #[test]
    fn schema_2_tables_are_kept_and_permissions_carry_their_why() {
        let src = "schema = 2\nname = \"d\"\nversion = \"1.2.0\"\ndescription = \"x\"\nauthors = [\"h7\"]\n\
                   [h7]\napi = \"^1.0\"\n[permissions]\npresence = \"shows it\"\n\
                   [settings.show]\ntype = \"bool\"\ndefault = false\n";
        let table: Table = src.parse().unwrap();
        let out = rewrite(&table, &Found::default()).unwrap();
        assert!(out.contains("version = \"2.0.0\""));
        assert!(
            out.contains(
                "presence = { version = \"^2.0\", providers = [\"discord\"], why = \"shows it\" }"
            ),
            "{out}"
        );
        let parsed: Table = out.parse().unwrap();
        assert_eq!(parsed["settings"]["show"]["type"].as_str(), Some("bool"));
        assert!(!out.contains("api ="));
    }

    #[test]
    fn schema_2_permission_parameters_are_kept_and_headers_ignored() {
        let src = "schema = 2\nname = \"d\"\nversion = \"0.1.0\"\nauthors = [\"h7\"]\n\
                   [permissions]\nrun = { programs = [\"gh\", \"git\"], why = \"files issues\" }\n\
                   network = { hosts = [\"api.example.com\"], why = \"reads it\" }\nhistory = true\n";
        let table: Table = src.parse().unwrap();
        let found = Found {
            permissions: vec!["model".into()],
            programs: vec!["curl".into()],
            ..Found::default()
        };
        let out = rewrite(&table, &found).unwrap();
        assert!(
            out.contains(
                "exec = { version = \"^2.0\", programs = [\"gh\", \"git\"], why = \"files issues\" }"
            ),
            "{out}"
        );
        assert!(out.contains(
            "net = { version = \"^2.0\", hosts = [\"api.example.com\"], why = \"reads it\" }"
        ));
        assert!(out.contains("history = { version = \"^2.0\", scopes = [\"usage\"] }"));
        assert!(!out.contains("model") && !out.contains("curl"), "{out}");
        assert!(!out.contains("TODO(migrate): exec") && !out.contains("TODO(migrate): net"));
    }

    #[test]
    fn index_is_removed_and_code_scopes_are_declared() {
        let src = "name = \"d\"\n";
        let table: Table = src.parse().unwrap();
        let found = Found {
            permissions: vec!["index".into(), "history".into()],
            scopes: [("windows", ["drive"].into()), ("chat", ["write"].into())].into(),
            services: ["chat"].into(),
            ..Found::default()
        };
        let out = rewrite(&table, &found).unwrap();
        assert!(out.contains("chat = { version = \"^2.0\", scopes = [\"write\"] }"));
        assert!(out.contains("windows = { version = \"^2.0\", scopes = [\"drive\"] }"));
        assert!(out.contains("history = { version = \"^2.0\", scopes = [\"usage\"] }"));
        assert!(out.contains("\"index\" (the search index) is removed in 0.5"));
    }

    #[test]
    fn v1_sessions_was_driving_other_threads() {
        let table: Table = "name = \"d\"\n".parse().unwrap();
        let found = Found {
            permissions: vec!["sessions".into()],
            ..Found::default()
        };
        let out = rewrite(&table, &found).unwrap();
        assert!(
            out.contains("sessions = { version = \"^2.0\", scopes = [\"drive\"] }"),
            "{out}"
        );
    }

    #[test]
    fn schema_1_reads_only_the_header_permissions() {
        let src = "name = \"d\"\npermissions = [\"run\", \"network\"]\nrun = [\"gh\"]\n";
        let table: Table = src.parse().unwrap();
        let found = Found {
            permissions: vec!["model".into()],
            ..Found::default()
        };
        let out = rewrite(&table, &found).unwrap();
        assert!(out.contains("model = \"^2.0\""), "{out}");
        assert!(!out.contains("exec =") && !out.contains("net ="), "{out}");
        assert!(out.contains("were not carried over"));
    }

    #[test]
    fn schema_2_lazy_triggers_become_on() {
        let src = "schema = 2\nname = \"d\"\nversion = \"0.1.0\"\nauthors = [\"h7\"]\n\
                   [load]\nlazy = true\nevents = [\"turn_ended\", \"odd\"]\nfiles = [\"Cargo.toml\"]\n\
                   [commands.wt]\ndescription = \"Worktrees\"\n";
        let table: Table = src.parse().unwrap();
        let found = Found {
            keys: [(
                "threads".to_string(),
                ("ctrl+t".to_string(), "Threads".to_string()),
            )]
            .into(),
            ..Found::default()
        };
        let out = rewrite(&table, &found).unwrap();
        assert!(
            out.contains(
                "\n[load]\n# TODO(migrate): the v1 lazy event \"odd\" has no v2 signal: pick a trigger\n\
                 on = [\"command:wt\", \"key:d.threads\", \"event:Sessions.TurnEnded\", \"file:Cargo.toml\"]\neager = false\n"
            ),
            "{out}"
        );
        let eager: Table = "schema = 2\nname = \"d\"\n[load]\nlazy = false\n"
            .parse()
            .unwrap();
        assert!(
            rewrite(&eager, &Found::default())
                .unwrap()
                .contains("eager = true")
        );
    }

    #[test]
    fn a_lazy_plugin_keeps_its_declared_key_triggers() {
        // The key is mapped with a computed h7.key: found has no action.
        let src = "schema = 2\nname = \"d\"\nversion = \"0.1.0\"\nchangelog = \"NEWS.md\"\n\
                   [load]\nlazy = true\n[keys.\"ctrl+b\"]\ndescription = \"B\"\n";
        let out = rewrite(&src.parse().unwrap(), &Found::default()).unwrap();
        assert!(
            out.contains(
                "# TODO(migrate): the v1 key \"ctrl+b\" loaded the plugin: add \"key:d.<action>\""
            ),
            "{out}"
        );
        assert!(!out.contains("changelog"), "{out}");
        // No trigger at all: said so.
        let src = "schema = 2\nname = \"d\"\n[load]\nlazy = true\n";
        let out = rewrite(&src.parse().unwrap(), &Found::default()).unwrap();
        assert!(out.contains("nothing loads the plugin"), "{out}");
    }

    #[test]
    fn reasons_for_one_service_are_joined() {
        let src = "schema = 2\nname = \"d\"\n[permissions]\nbypass = \"skips prompts\"\nsessions = \"drives threads\"\n";
        let out = rewrite(&src.parse().unwrap(), &Found::default()).unwrap();
        assert!(
            out.contains("why = \"skips prompts; drives threads\""),
            "{out}"
        );
    }

    #[test]
    fn a_narrower_stays_eager() {
        let src = "schema = 2\nname = \"d\"\n[load]\nlazy = true\nevents = [\"turn_ended\"]\n";
        let table: Table = src.parse().unwrap();
        let mut found = Found::default();
        found.scopes.insert("approvals", BTreeSet::from(["narrow"]));
        let out = rewrite(&table, &found).unwrap();
        assert!(out.contains("eager = true"), "{out}");
        assert!(
            !out.contains("eager = false") && !out.contains("drop eager"),
            "{out}"
        );
    }

    #[test]
    fn a_lazy_plugin_with_lasting_calls_stays_eager() {
        let src = "schema = 2\nname = \"d\"\n[load]\nlazy = true\nevents = [\"turn_ended\"]\n";
        let table: Table = src.parse().unwrap();
        let found = Found {
            lasting: BTreeSet::from(["Input:Idle", "UI:SetWorkingWords"]),
            ..Found::default()
        };
        let out = rewrite(&table, &found).unwrap();
        assert!(
            out.contains("\n[load]\n# Input:Idle, UI:SetWorkingWords: lasting calls, refused while a lazy plugin loads: keep eager\neager = true\n"),
            "{out}"
        );
        assert!(
            !out.contains("eager = false") && !out.contains("\non = "),
            "{out}"
        );
    }

    #[test]
    fn a_long_reason_is_cut_with_a_todo() {
        let long = "x".repeat(250);
        let src = format!(
            "schema = 2\nname = \"d\"\nversion = \"1.0.0\"\nauthors = [\"h7\"]\n\
             [permissions]\npresence = \"{long}\"\n"
        );
        let table: Table = src.parse().unwrap();
        let out = rewrite(&table, &Found::default()).unwrap();
        let parsed: Table = out.parse().unwrap();
        let why = parsed["services"]["presence"]["why"].as_str().unwrap();
        assert_eq!(why.chars().count(), 200);
        assert!(
            out.contains("presence: the v1 reason was cut to 200"),
            "{out}"
        );
    }

    #[test]
    fn quoted_and_dotted_keys_give_valid_toml() {
        let src = "schema = 2\nname = \"d\"\nversion = \"0.1.0\"\nauthors = [\"h7\"]\n\
                   settings.root.type = \"bool\"\nsettings.root.default = true\n\
                   ['h7']\napi = \"^1.0\"\n[\"storage\".stores.cache]\nscope = \"global\"\nschema = \"any\"\n";
        let table: Table = src.parse().unwrap();
        let found = Found {
            store: true,
            ..Found::default()
        };
        let out = rewrite(&table, &found).unwrap();
        let parsed: Table = out.parse().unwrap();
        assert_eq!(parsed["h7"]["min"].as_str(), Some("0.5.0"));
        assert!(parsed["h7"].get("api").is_none());
        assert_eq!(parsed["settings"]["root"]["type"].as_str(), Some("bool"));
        let stores = &parsed["storage"]["stores"];
        assert_eq!(stores["cache"]["scope"].as_str(), Some("global"));
        assert_eq!(stores["default"]["schema"].as_str(), Some("any"));
        assert!(out.contains("TODO(migrate): add a schema"));
    }

    #[test]
    fn stores_have_a_version_and_the_v1_import() {
        let found = Found {
            store: true,
            ..Found::default()
        };
        let out = rewrite(&"name = \"d\"\n".parse().unwrap(), &found).unwrap();
        let parsed: Table = out.parse().unwrap();
        assert_eq!(
            parsed["storage"]["stores"]["default"]["version"].as_integer(),
            Some(1)
        );
        assert!(out.contains("Storage:Migrate(store, 0, fn)"), "{out}");
        let src = "schema = 2\nname = \"d\"\n[storage]\nquota = \"1MB\"\n";
        let out = rewrite(&src.parse().unwrap(), &found).unwrap();
        let parsed: Table = out.parse().unwrap();
        assert_eq!(
            parsed["storage"]["stores"]["default"]["version"].as_integer(),
            Some(1)
        );
    }

    #[test]
    fn schema_2_only_declarations_are_replaced() {
        let src = "schema = 2\nname = \"d\"\nodd = 1\n\
                   [events.ready]\ndoc = \"x\"\n\
                   [exports]\nprovides = { \"d.status\" = \"1.3.0\", \"d.more\" = \"1.10.0\" }\nuses = { \"git.status\" = \"^1\" }\n\
                   [storage]\nquota = \"1MB\"\nfiles = true\nlog_quota = \"2MB\"\n";
        let out = rewrite(&src.parse().unwrap(), &Found::default()).unwrap();
        let parsed: Table = out.parse().unwrap();
        assert!(parsed.get("events").is_none(), "{out}");
        assert!(out.contains("schema 3 has no [events] (v1 published ready)"));
        assert_eq!(parsed["exports"]["version"].as_str(), Some("1.10.0"));
        assert!(parsed["exports"].get("provides").is_none());
        assert!(out.contains("v1 used the interfaces git.status ^1"));
        let storage = parsed["storage"].as_table().unwrap();
        assert_eq!(storage.keys().collect::<Vec<_>>(), ["quota"]);
        assert!(
            out.contains("fs = { version = \"^2.0\", write = [\"$data\"] }"),
            "{out}"
        );
        assert!(out.contains("schema 3 has no key odd"));
    }

    #[test]
    fn only_file_reads_ask_for_read_paths() {
        let src = "name = \"d\"\n";
        let helpers = Found {
            services: ["fs"].into(),
            ..Found::default()
        };
        let out = rewrite(&src.parse().unwrap(), &helpers).unwrap();
        assert!(
            out.contains("schema 3 refuses fs without read or write: add the paths it needs, or drop Fs\nfs = \"^2.0\"\n"),
            "{out}"
        );
        assert!(!out.contains("$workspace"), "{out}");
        let reads = Found {
            fs_reads: true,
            ..helpers
        };
        let out = rewrite(&src.parse().unwrap(), &reads).unwrap();
        assert!(
            out.contains("fs = { version = \"^2.0\", read = [\"$workspace\"] }"),
            "{out}"
        );
    }

    #[test]
    fn lazy_files_become_root_triggers() {
        let src = "schema = 2\nname = \"d\"\n[load]\nlazy = true\n\
                   files = [\"*.csproj\", \"**/Cargo.toml\", \".\\\\go.mod\", \"src/**/x\"]\n";
        let out = rewrite(&src.parse().unwrap(), &Found::default()).unwrap();
        let parsed: Table = out.parse().unwrap();
        let on: Vec<&str> = (parsed["load"]["on"].as_array().unwrap().iter())
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            on,
            ["file:*.csproj", "file:Cargo.toml", "file:go.mod"],
            "{out}"
        );
        assert!(out.contains("\"**/Cargo.toml\" is \"file:Cargo.toml\" now"));
        assert!(out.contains("the v1 lazy file \"src/**/x\" is not a name at the folder's root"));
    }

    #[test]
    fn header_permissions_are_not_reported_lost() {
        let src = "name = \"d\"\npermissions = [\"run\", \"agents\"]\nrun = [\"git\"]\n";
        let found = Found {
            permissions: vec!["run".into(), "agents".into()],
            programs: vec!["git".into()],
            ..Found::default()
        };
        let out = rewrite(&src.parse().unwrap(), &found).unwrap();
        assert!(!out.contains("not carried over"), "{out}");
        let found = Found {
            permissions: vec!["run".into()],
            ..Found::default()
        };
        let out = rewrite(&src.parse().unwrap(), &found).unwrap();
        assert!(
            out.contains("not carried over: permissions \"agents\"; run \"git\""),
            "{out}"
        );
    }

    #[test]
    fn agents_from_code_get_read_and_the_permission_start() {
        let table: Table = "name = \"d\"\n".parse().unwrap();
        let found = Found {
            services: ["agents"].into(),
            scopes: [("agents", BTreeSet::new())].into(),
            ..Found::default()
        };
        let out = rewrite(&table, &found).unwrap();
        assert!(
            out.contains("agents = { version = \"^2.0\", scopes = [\"read\"] }"),
            "{out}"
        );
        let found = Found {
            permissions: vec!["agents".into()],
            ..found
        };
        let out = rewrite(&table, &found).unwrap();
        assert!(
            out.contains("agents = { version = \"^2.0\", scopes = [\"start\"] }"),
            "{out}"
        );
    }

    #[test]
    fn a_missing_description_is_written_with_a_todo_and_authors_are_optional() {
        let out = rewrite(&"name = \"d\"\n".parse().unwrap(), &Found::default()).unwrap();
        assert!(
            out.contains(
                "# TODO(migrate): say in one line what the plugin does\ndescription = \"\"\n"
            ),
            "{out}"
        );
        assert!(!out.contains("authors"), "{out}");
        let parsed: Table = out.parse().unwrap();
        assert_eq!(parsed["description"].as_str(), Some(""));
    }

    #[test]
    fn keywords_stay_keywords() {
        let src = "name = \"d\"\nkeywords = [\"presence\", \"discord\"]\n";
        let out = rewrite(&src.parse().unwrap(), &Found::default()).unwrap();
        let parsed: Table = out.parse().unwrap();
        assert_eq!(
            parsed["keywords"].as_array().map(Vec::len),
            Some(2),
            "{out}"
        );
        assert!(parsed.get("categories").is_none(), "{out}");
    }

    #[test]
    fn a_breaking_bump_asks_to_check_the_ranges() {
        let out = rewrite(
            &"name = \"d\"\nversion = \"1.2.3\"\n".parse().unwrap(),
            &Found::default(),
        )
        .unwrap();
        assert!(
            out.contains("went from 1.2.3 to 2.0.0 (a breaking change)"),
            "{out}"
        );
        let out = rewrite(&"name = \"d\"\n".parse().unwrap(), &Found::default()).unwrap();
        assert!(!out.contains("went from"), "{out}");
    }

    #[test]
    fn an_init_that_returns_a_value_gets_exports() {
        let found = Found {
            exports: true,
            ..Found::default()
        };
        let out = rewrite(&"name = \"motion\"\n".parse().unwrap(), &found).unwrap();
        let parsed: Table = out.parse().unwrap();
        assert_eq!(parsed["exports"]["version"].as_str(), Some("1.0.0"));
        assert!(out.contains("call Plugins:Export at load"), "{out}");
    }

    #[test]
    fn settings_keep_their_file_order_and_comments() {
        let src = "name = \"d\"\n\n\
            [settings.show_title]\ntype = \"bool\"\ndefault = true\n\n\
            # Spaces around the id are trimmed.\n\
            [settings.client_id]\ntype = \"string\"\n# the app id\ndefault = \"x\"\n\n\
            [storage]\nfiles = true\n\n\
            [storage.stores.cache]\nscope = \"global\"\nversion = 1\nschema = \"any\"\n\n\
            [settings.every_s]\ntype = \"number\"\ndefault = 5\n";
        let table: Table = src.parse().unwrap();
        let out = rewrite_source(&table, Some(src), &Found::default()).unwrap();
        let at = |needle: &str| {
            out.find(needle)
                .unwrap_or_else(|| panic!("{needle}: {out}"))
        };
        assert!(
            at("[settings.show_title]") < at("[settings.client_id]"),
            "{out}"
        );
        assert!(
            at("[settings.client_id]") < at("[settings.every_s]"),
            "{out}"
        );
        assert!(
            at("# Spaces around the id are trimmed.") < at("[settings.client_id]"),
            "{out}"
        );
        assert!(out.contains("# the app id\ndefault = \"x\""), "{out}");
        // The changed [storage] is written afresh: files is gone.
        assert!(!out.contains("files = true"), "{out}");
        assert!(out.contains("[storage.stores.cache]"), "{out}");
        let parsed: Table = out.parse().unwrap();
        assert_eq!(parsed["settings"], table["settings"]);
    }
}
