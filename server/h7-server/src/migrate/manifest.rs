//! A v1 `plugin.toml` (schema 1 or 2) written as schema 3: `[services]`
//! from the permissions and the API calls found, the commands and keys
//! the code declares, the settings and other tables kept as written.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use toml::{Table, Value};

use super::luau::{Found, SERVICES, TODO};

/// Top-level tables this module writes itself; every other table of a
/// schema 2 manifest is copied as it was written.
const REWRITTEN: &[&str] = &[
    "h7",
    "dependencies",
    "permissions",
    "load",
    "commands",
    "keys",
];

/// The schema 3 manifest. `table` is the v1 manifest, `src` its text.
pub fn rewrite(src: &str, table: &Table, found: &Found) -> String {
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

    let _ = write!(
        out,
        "\n[load]\n# {TODO} v1 plugins loaded at start: pick lazy triggers (on = [\"command:x\", \"event:Sessions.TurnEnded\"]) instead\neager = true\n"
    );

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
        let _ = write!(
            out,
            "\n[storage.stores.default]\nscope = \"global\"\n# {TODO} add a schema: the v1 store held any value\nschema = \"any\"\n"
        );
    }
    let kept = kept_tables(src);
    if !kept.is_empty() {
        out.push('\n');
        out.push_str(kept.trim_end());
        out.push('\n');
    }
    out
}

/// `[services]`: from the declared permissions, the header's, and the
/// services the code calls.
fn services(out: &mut String, table: &Table, found: &Found) {
    let mut permissions: BTreeSet<String> = found.permissions.iter().cloned().collect();
    let mut why: BTreeMap<String, String> = BTreeMap::new();
    match table.get("permissions") {
        Some(Value::Array(list)) => {
            permissions.extend(list.iter().filter_map(Value::as_str).map(String::from));
        }
        Some(Value::Table(t)) => {
            for (k, v) in t {
                permissions.insert(k.clone());
                if let Some(reason) = v.as_str() {
                    why.insert(k.clone(), reason.to_string());
                }
            }
        }
        _ => {}
    }
    let mut programs: BTreeSet<String> = found.programs.iter().cloned().collect();
    if let Some(Value::Array(run)) = table.get("run") {
        programs.extend(run.iter().filter_map(Value::as_str).map(String::from));
    }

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
    let mut unknown = Vec::new();
    for p in &permissions {
        let (service, scope) = match p.as_str() {
            "model" => ("model", None),
            "presence" => ("presence", None),
            "run" => ("exec", None),
            "agents" => ("agents", Some("start")),
            "bypass" => ("sessions", Some("bypass")),
            "sessions" => ("sessions", Some("read")),
            "notify" => ("notify", None),
            "history" | "index" => ("history", None),
            "manage" => ("plugins", Some("manage")),
            "network" => ("net", None),
            other => {
                unknown.push(other.to_string());
                continue;
            }
        };
        let entry = entries.entry(service).or_default();
        entry.scopes.extend(scope);
        if let Some(reason) = why.get(p) {
            entry.why = Some(reason.clone());
        }
    }
    if let Some(e) = entries.get_mut("sessions")
        && e.scopes.is_empty()
    {
        e.scopes.insert("read");
    }
    if let Some(e) = entries.get_mut("agents")
        && e.scopes.is_empty()
    {
        e.scopes.insert("start");
    }
    if let Some(e) = entries.get_mut("exec") {
        let list = programs.iter().map(|p| Value::from(p.as_str())).collect();
        e.params.push(("programs", Value::Array(list)));
        if programs.is_empty() {
            e.todo = Some("list the programs it runs".into());
        }
    }
    if let Some(e) = entries.get_mut("net") {
        e.params.push(("hosts", Value::Array(Vec::new())));
        e.todo = Some("list the hosts it calls".into());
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
    for p in unknown {
        let _ = writeln!(
            out,
            "# {TODO} the v1 permission \"{p}\" has no service: see the v2 API reference (Approvals for hooks)"
        );
    }
}

/// The text of every table not in [`REWRITTEN`], as written.
fn kept_tables(src: &str) -> String {
    let mut out = String::new();
    let mut keep = false;
    for line in src.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            let name = trimmed
                .trim_start_matches('[')
                .split(['.', ']'])
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"');
            keep = !REWRITTEN.contains(&name);
        }
        if keep {
            out.push_str(line);
        }
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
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
        let out = rewrite(src, &table, &found());
        assert_eq!(
            out,
            "schema = 3\nname = \"demo\"\nversion = \"0.5.0\"\ndescription = \"d\"\nauthors = [\"h7\"]\ndefault = true\n\
             \n[h7]\nmin = \"0.5.0\"\n\
             \n[services]\ninput = \"^2.0\"\nsessions = { version = \"^2.0\", scopes = [\"bypass\"] }\n\
             exec = { version = \"^2.0\", programs = [\"gh\"] }\n\
             \n[dependencies]\nmotion = \"*\"\n\
             \n[load]\n# TODO(migrate): v1 plugins loaded at start: pick lazy triggers (on = [\"command:x\", \"event:Sessions.TurnEnded\"]) instead\neager = true\n\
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
        let out = rewrite(src, &table, &Found::default());
        assert!(out.contains("version = \"2.0.0\""));
        assert!(out.contains("presence = { version = \"^2.0\", why = \"shows it\" }"));
        assert!(
            out.ends_with("[settings.show]\ntype = \"bool\"\ndefault = false\n"),
            "{out}"
        );
        assert!(!out.contains("api ="));
        out.parse::<Table>().unwrap();
    }
}
