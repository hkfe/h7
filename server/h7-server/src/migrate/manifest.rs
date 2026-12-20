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
];

/// The schema 3 manifest from the v1 one, `table`. The error says why
/// the result would not be valid TOML; nothing is written then.
pub fn rewrite(table: &Table, found: &Found) -> Result<String, String> {
    let mut out = String::from("schema = 3\n");
    let str_of = |key: &str| table.get(key).and_then(Value::as_str);
    let mut todos: Vec<String> = Vec::new();

    if let Some(v) = table.get("name") {
        let _ = writeln!(out, "name = {v}");
    }
    let version = str_of("version").map_or_else(|| "0.1.0".to_string(), bump);
    let _ = writeln!(out, "version = {}", Value::from(version));
    if let Some(v) = table.get("description") {
        let _ = writeln!(out, "description = {v}");
    }
    match (table.get("authors"), str_of("author")) {
        (Some(v), _) => {
            let _ = writeln!(out, "authors = {v}");
        }
        (None, Some(a)) => {
            let _ = writeln!(out, "authors = {}", Value::Array(vec![Value::from(a)]));
        }
        (None, None) => todos.push("authors is required".into()),
    }
    for key in ["license", "repository"] {
        if let Some(v) = table.get(key) {
            let _ = writeln!(out, "{key} = {v}");
        }
    }
    if let Some(v) = table.get("keywords") {
        todos.push("categories come from a fixed list: check these (they were keywords)".into());
        let _ = writeln!(out, "categories = {v}");
    }
    if let Some(v) = table.get("default") {
        let _ = writeln!(out, "default = {v}");
    }
    // The other keys: plain values here, tables at the end.
    let mut kept = Table::new();
    for (k, v) in table {
        if HANDLED.contains(&k.as_str()) {
            continue;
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

    out.push_str("\n[h7]\nmin = \"0.5.0\"\n");
    services(&mut out, table, found);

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
        let schema_todo = format!("# {TODO} add a schema: the v1 store held any value\n");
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
                    default.insert("schema".into(), Value::from("any"));
                    stores.insert("default".into(), Value::Table(default));
                    out.push('\n');
                    out.push_str(&schema_todo);
                }
            }
            _ => {
                let _ = write!(
                    out,
                    "\n[storage.stores.default]\nscope = \"global\"\n{schema_todo}schema = \"any\"\n"
                );
            }
        }
    }
    if !kept.is_empty() {
        let text = toml::to_string(&kept).map_err(|e| format!("plugin.toml: {e}"))?;
        out.push('\n');
        out.push_str(text.trim());
        out.push('\n');
    }
    out.parse::<Table>()
        .map_err(|e| format!("the migrated plugin.toml is not valid TOML: {e}"))?;
    Ok(out)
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
    on.extend(strings("files").iter().map(|f| format!("file:{f}")));
    let mut seen = BTreeSet::new();
    on.retain(|t| seen.insert(t.clone()));
    out.push_str("\n[load]\n");
    for todo in todos {
        let _ = writeln!(out, "# {TODO} {todo}");
    }
    let list = Value::Array(on.into_iter().map(Value::from).collect());
    let _ = write!(out, "on = {list}\neager = false\n");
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
fn services(out: &mut String, table: &Table, found: &Found) {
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
    if schema < 2 && (table.contains_key("permissions") || table.contains_key("run")) {
        unknown.push("v1 read a schema 1 plugin's permissions from its --! lines only: the plugin.toml permissions and run lists were not carried over".to_string());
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
        if let Some(reason) = &declared.why {
            entry.why = Some(reason.clone());
        }
    }
    for (service, scope) in [
        ("sessions", "read"),
        ("agents", "start"),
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
    if let Some(e) = entries.get_mut("fs") {
        e.params
            .push(("read", Value::Array(vec![Value::from("$workspace")])));
        e.todo = Some("check the paths it reads ($workspace, $data, ...)".into());
    }

    out.push_str("\n[services]\n");
    for (key, _) in SERVICES {
        let Some(e) = entries.get(key) else {
            continue;
        };
        if let Some(todo) = &e.todo {
            let _ = writeln!(out, "# {TODO} {key}: {todo}");
        }
        if e.scopes.is_empty() && e.why.is_none() && e.params.is_empty() {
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
        if let Some(w) = &e.why {
            parts.push(format!("why = {}", Value::from(w.as_str())));
        }
        let _ = writeln!(out, "{key} = {{ {} }}", parts.join(", "));
    }
    for text in unknown {
        let _ = writeln!(out, "# {TODO} {text}");
    }
}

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
            "schema = 3\nname = \"demo\"\nversion = \"0.5.0\"\ndescription = \"d\"\nauthors = [\"h7\"]\ndefault = true\n\
             \n[h7]\nmin = \"0.5.0\"\n\
             \n[services]\ninput = \"^2.0\"\nsessions = { version = \"^2.0\", scopes = [\"read\"] }\n\
             exec = { version = \"^2.0\", programs = [\"gh\"] }\n\
             # TODO(migrate): v1 read a schema 1 plugin's permissions from its --! lines only: the plugin.toml permissions and run lists were not carried over\n\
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
}
