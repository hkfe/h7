//! The service registry is the one list of what a plugin may declare.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;

use h7_plugins_host::manifest::parse;
use h7_plugins_host::manifest::services::{self, Form};

fn manifest(
    extra: &str,
) -> Result<h7_plugins_host::manifest::Manifest, Vec<h7_plugins_host::manifest::Problem>> {
    let text = format!(
        "schema = 2\nname = \"probe\"\nversion = \"0.1.0\"\ndescription = \"t\"\n[h7]\napi = \"^1\"\n{extra}\n"
    );
    parse(&text, "plugin.toml")
}

/// A `[permissions]` line declaring `key` in the form it takes.
fn declare(key: &str) -> String {
    let form = services::get(key).expect("a registry key").form;
    match form {
        Form::Reason => format!("{key} = \"why\""),
        Form::Programs => format!("{key} = {{ programs = [\"git\"] }}"),
        Form::Hosts => format!("{key} = {{ hosts = [\"api.github.com\"] }}"),
    }
}

#[test]
fn the_manifest_accepts_exactly_the_registry_keys() {
    let keys: BTreeSet<&str> = services::keys().collect();
    assert!(!keys.is_empty());
    let lines: Vec<String> = keys.iter().map(|k| declare(k)).collect();
    let m = manifest(&format!("[permissions]\n{}", lines.join("\n")))
        .unwrap_or_else(|p| panic!("{p:?}"));
    let declared: BTreeSet<String> = m.permissions.names().into_iter().collect();
    let keys: BTreeSet<String> = keys.into_iter().map(String::from).collect();
    assert_eq!(declared, keys);
}

#[test]
fn keys_outside_the_registry_are_refused() {
    for key in ["index", "context", "prompt", "alter", "steer", "nope"] {
        assert!(services::get(key).is_none(), "{key}");
        let refused = manifest(&format!("[permissions]\n{key} = true")).unwrap_err();
        assert!(
            refused
                .iter()
                .any(|p| p.key == ["permissions".to_string(), key.to_string()]),
            "{key}: {refused:?}"
        );
    }
}

#[test]
fn a_hook_service_loads_eagerly() {
    let hooks: Vec<&str> = services::SERVICES
        .iter()
        .filter(|s| s.hook)
        .map(|s| s.key)
        .collect();
    assert_eq!(hooks, ["guard"]);
    for hook in hooks {
        let refused = manifest(&format!(
            "[permissions]\n{}\n[load]\nlazy = true",
            declare(hook)
        ))
        .unwrap_err();
        assert!(
            refused.iter().any(|p| p.message.contains("loads eagerly")),
            "{refused:?}"
        );
    }
}

#[test]
fn registry_keys_are_unique() {
    let mut seen = BTreeSet::new();
    for s in services::SERVICES {
        assert!(seen.insert(s.key), "{} twice", s.key);
    }
}

// Schema 1 (`--!` headers and `permissions = [...]`) took any name without
// a word, and dropped `network` without one.
#[test]
fn schema_1_warns_for_names_outside_the_registry() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("probe.luau");
    std::fs::write(&file, "--! permissions: model, index, network\nreturn {}\n").unwrap();
    let m = h7_plugins_host::manifest::parse_loose(&file).unwrap_or_else(|p| panic!("{p:?}"));
    let warned: Vec<&str> = m.warnings.iter().map(|p| p.message.as_str()).collect();
    assert_eq!(warned.len(), 2, "{warned:?}");
    assert!(
        warned
            .iter()
            .any(|w| w.starts_with("index is not a permission"))
    );
    assert!(warned.iter().any(|w| w.contains("schema-2 plugin.toml")));
    // What it warns about is left out.
    assert_eq!(m.permissions.names(), ["model"]);

    let v1 = "name = \"probe\"\nversion = \"0.1.0\"\npermissions = [\"model\", \"index\"]\n";
    let m = parse(v1, "plugin.toml").unwrap_or_else(|p| panic!("{p:?}"));
    assert!(
        m.warnings
            .iter()
            .any(|p| p.message.starts_with("index is not a permission")),
        "{:?}",
        m.warnings
    );
    assert_eq!(m.permissions.names(), ["model"]);
}

// A schema-1 folder's permissions are its `--!` headers: plugin.toml's
// list, and its warnings, give way to them.
#[test]
fn a_schema_1_folder_warns_once_from_its_headers() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("probe");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.toml"),
        "name = \"probe\"\nversion = \"0.1.0\"\npermissions = [\"model\", \"index\"]\n",
    )
    .unwrap();
    std::fs::write(
        plugin.join("init.luau"),
        "--! permissions: model, index\nreturn {}\n",
    )
    .unwrap();
    let m = h7_plugins_host::manifest::parse_dir(&plugin).unwrap_or_else(|p| panic!("{p:?}"));
    let warned: Vec<&str> = m.warnings.iter().map(|p| p.message.as_str()).collect();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(
        warned[0].starts_with("index is not a permission"),
        "{warned:?}"
    );
    assert_eq!(m.permissions.names(), ["model"]);

    // A list of the wrong shape is still said.
    std::fs::write(
        plugin.join("plugin.toml"),
        "name = \"probe\"\nversion = \"0.1.0\"\npermissions = [42]\n",
    )
    .unwrap();
    let m = h7_plugins_host::manifest::parse_dir(&plugin).unwrap_or_else(|p| panic!("{p:?}"));
    assert!(
        m.warnings
            .iter()
            .any(|p| p.message == "permissions must be a list of text"),
        "{:?}",
        m.warnings
    );
}

// The headers replace plugin.toml's list, so its warnings go too: the old
// filter rebuilt the name from the message ("old name" read as "old").
#[test]
fn a_schema_1_folder_drops_every_warning_about_the_replaced_list() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("probe");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.toml"),
        "name = \"probe\"\nversion = \"0.1.0\"\npermissions = [\"old name\", \"network\"]\n",
    )
    .unwrap();
    std::fs::write(
        plugin.join("init.luau"),
        "--! permissions: model\nreturn {}\n",
    )
    .unwrap();
    let m = h7_plugins_host::manifest::parse_dir(&plugin).unwrap_or_else(|p| panic!("{p:?}"));
    assert!(m.warnings.is_empty(), "{:?}", m.warnings);
    assert_eq!(m.permissions.names(), ["model"]);
}

// Header warnings named no file: in a plugin of several modules the bad
// `--!` line could not be found.
#[test]
fn schema_1_header_warnings_say_where() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("probe");
    std::fs::create_dir_all(plugin.join("lib")).unwrap();
    std::fs::write(
        plugin.join("init.luau"),
        "--! permissions: model\nreturn {}\n",
    )
    .unwrap();
    std::fs::write(
        plugin.join("lib").join("util.luau"),
        "local x = 1\n  --!  permissions: run, bogus\n--! run: gh, -helper\nreturn x\n",
    )
    .unwrap();
    let m = h7_plugins_host::manifest::parse_dir(&plugin).unwrap_or_else(|p| panic!("{p:?}"));
    let at = |text: &str| {
        let p = (m.warnings.iter())
            .find(|p| p.message.contains(text))
            .unwrap_or_else(|| panic!("{text}: {:?}", m.warnings));
        let (file, line, column) = p.at.clone().expect("a place");
        assert!(file.ends_with("util.luau"), "{file}");
        (line, column)
    };
    assert_eq!(at("bogus is not a permission"), (2, 26));
    assert_eq!(at("\"-helper\" is not a program name"), (3, 14));
    assert_eq!(m.warnings.len(), 2, "{:?}", m.warnings);
    assert_eq!(m.permissions.names(), ["model", "run"]);
    assert_eq!(m.permissions.run.as_ref().unwrap().items, ["gh"]);
}

// A plugin with many bad names gets at most the problem cap, not one each.
#[test]
fn schema_1_header_warnings_are_capped() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("probe.luau");
    let names: Vec<String> = (0..300).map(|i| format!("bad{i}")).collect();
    std::fs::write(&file, format!("--! permissions: {}\n", names.join(", "))).unwrap();
    let m = h7_plugins_host::manifest::parse_loose(&file).unwrap_or_else(|p| panic!("{p:?}"));
    assert_eq!(m.warnings.len(), 100);
}

// Each name recounted its line's characters for its column: a long line
// of short names took minutes.
#[test]
fn a_long_header_line_reads_in_linear_time() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("probe.luau");
    let line = format!("--! run: {}-helper\n", "git, ".repeat(200_000));
    std::fs::write(&file, format!("--! permissions: run\n{line}")).unwrap();
    let started = std::time::Instant::now();
    let m = h7_plugins_host::manifest::parse_loose(&file).unwrap_or_else(|p| panic!("{p:?}"));
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    let [w] = &m.warnings[..] else {
        panic!("{:?}", m.warnings);
    };
    assert_eq!(
        w.at.as_ref().map(|a| (a.1, a.2)),
        Some((2, 10 + 5 * 200_000))
    );
    assert_eq!(m.permissions.run.as_ref().unwrap().items, ["git"]);
}

// Columns count characters, not bytes.
#[test]
fn header_columns_count_characters() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("probe.luau");
    std::fs::write(&file, "--! run: über, -x\n").unwrap();
    let m = h7_plugins_host::manifest::parse_loose(&file).unwrap_or_else(|p| panic!("{p:?}"));
    let mut at: Vec<_> = (m.warnings.iter())
        .map(|w| w.at.as_ref().map(|a| a.2))
        .collect();
    at.sort();
    assert_eq!(at, [Some(10), Some(16)], "{:?}", m.warnings);
}

// parse() kept "-helper" in a schema-1 `run` list while the header path,
// the runtime and the CLI left it out.
#[test]
fn a_schema_1_run_list_leaves_out_what_is_not_a_program() {
    let m = parse(
        "name = \"probe\"\nversion = \"0.1.0\"\npermissions = [\"run\"]\nrun = [\"git\", \"-helper\"]\n",
        "plugin.toml",
    )
    .unwrap_or_else(|p| panic!("{p:?}"));
    assert_eq!(m.permissions.run.as_ref().unwrap().items, ["git"]);
    let said: Vec<&str> = (m.warnings.iter())
        .map(|w| w.message.as_str())
        .filter(|m| m.contains("program"))
        .collect();
    let [w] = &said[..] else {
        panic!("{:?}", m.warnings);
    };
    assert!(w.contains("\"-helper\" is not a program name"), "{w}");
    // The header path says the same of the same name.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("probe.luau");
    std::fs::write(&file, "--! permissions: run\n--! run: git, -helper\n").unwrap();
    let h = h7_plugins_host::manifest::parse_loose(&file).unwrap_or_else(|p| panic!("{p:?}"));
    assert_eq!(h.permissions.run.as_ref().unwrap().items, ["git"]);
    assert_eq!(h.warnings[0].message, *w);
}

// Each program was looked for among those already kept: many distinct
// names took quadratic time.
#[test]
fn many_distinct_programs_read_in_linear_time() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("probe.luau");
    let names: Vec<String> = (0..100_000).map(|i| format!("p{i}")).collect();
    let code = format!("--! permissions: run\n--! run: {}\n", names.join(", "));
    std::fs::write(&file, code).unwrap();
    let started = std::time::Instant::now();
    let m = h7_plugins_host::manifest::parse_loose(&file).unwrap_or_else(|p| panic!("{p:?}"));
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    let run = &m.permissions.run.as_ref().unwrap().items;
    assert_eq!(run.len(), names.len());
    assert_eq!(run.iter().collect::<BTreeSet<_>>().len(), names.len());
}

// network is no schema-1 permission, so it is not offered as one.
#[test]
fn schema_1_diagnostics_list_only_schema_1_keys() {
    let problem = services::schema_1_problem("nope").unwrap();
    let listed = problem
        .split("(they are ")
        .nth(1)
        .unwrap()
        .trim_end_matches(')');
    let listed: Vec<&str> = listed.split(", ").collect();
    let keys: Vec<&str> = services::schema_1_keys().collect();
    assert_eq!(listed, keys);
    assert!(!listed.contains(&"network"), "{problem}");
}
