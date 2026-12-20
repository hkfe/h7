//! Schema 3 rules that the fixtures cannot show: limits at their edge,
//! what a problem says, and what the registry index takes.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_manifest::{Manifest, index_entry, parse};

const HEAD: &str = "schema = 3\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n";

fn read(extra: &str) -> Result<Manifest, Vec<h7_manifest::Problem>> {
    parse(&format!("{HEAD}{extra}"), "plugin.toml")
}

/// The message of the problem at `key`.
fn said(extra: &str, key: &[&str]) -> String {
    let problems = read(extra).unwrap_err();
    problems
        .iter()
        .find(|p| p.key == key)
        .unwrap_or_else(|| panic!("no problem at {key:?}: {problems:?}"))
        .message
        .clone()
}

fn tools(n: usize) -> String {
    let mut text = String::from("[services]\ntools = \"^2.0\"\n");
    for i in 0..n {
        text.push_str(&format!("[tools.t{i}]\ndescription = \"d\"\n"));
    }
    text
}

#[test]
fn a_plugin_gives_at_most_32_tools() {
    assert_eq!(read(&tools(32)).unwrap().tools.len(), 32);
    assert!(said(&tools(33), &["tools"]).contains("at most 32 tools"));
}

#[test]
fn a_tool_name_fits_in_64_characters_with_its_prefix() {
    // mcp__h7__ + 14 + _ + 40 is 64.
    let fits = format!(
        "[services]\ntools = \"^2.0\"\n[tools.{}]\ndescription = \"d\"\n",
        "t".repeat(40)
    );
    let name = "x".repeat(14);
    let text =
        format!("schema = 3\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"d\"\n{fits}");
    assert!(parse(&text, "plugin.toml").is_ok());
    let over = text.replace(&name, &"x".repeat(15));
    let problems = parse(&over, "plugin.toml").unwrap_err();
    assert!(
        problems
            .iter()
            .any(|p| p.message.contains("the limit is 64")),
        "{problems:?}"
    );
}

#[test]
fn memory_has_a_floor_and_a_ceiling() {
    assert!(said("[load]\nmemory = 1\n", &["load", "memory"]).contains("from 4 to 256 MiB"));
    assert_eq!(
        read("[load]\nmemory = \"4MB\"\n").unwrap().load.memory,
        4 << 20
    );
}

#[test]
fn schema_2_keys_name_what_replaced_them() {
    assert!(said("[h7]\napi = \"^2\"\n", &["h7", "api"]).contains("[services]"));
    assert!(said("[load]\nlazy = true\n", &["load", "lazy"]).contains("eager = true"));
    assert!(said("[storage]\nfiles = true\n", &["storage", "files"]).contains("fs = "));
}

#[test]
fn an_empty_required_parameter_says_it_is_needed() {
    let text = "[services]\nexec = { version = \"^2.0\", programs = [] }\n";
    let message = said(text, &["services", "exec", "programs"]);
    assert!(message.contains("Exec needs at least one"), "{message}");
    assert!(!message.contains("leave it out"), "{message}");
    let optional = "[services]\nfs = { version = \"^2.0\", read = [] }\n";
    assert!(said(optional, &["services", "fs", "read"]).contains("leave it out"));
}

#[test]
fn signals_and_row_kinds_are_listed() {
    let on = &["load", "on", "0"];
    assert!(said("[load]\non = [\"event:Sessions.Get\"]\n", on).contains("TurnEnded"));
    assert!(said("[load]\non = [\"row:asistant\"]\n", on).contains("assistant"));
}

#[test]
fn a_row_trigger_takes_a_tool_kind_only_on_tool_rows() {
    let on = &["load", "on", "0"];
    assert!(said("[load]\non = [\"row:tool:agnet\"]\n", on).contains("edit"));
    assert!(said("[load]\non = [\"row:user:agent\"]\n", on).contains("only a tool row"));
    assert!(read("[load]\non = [\"row:tool:mcp\"]\n").is_ok());
}

#[test]
fn x_keys_under_services_grant_nothing() {
    let m = read("[services]\nx-note = \"mine\"\nx-fs = { version = \"^2.0\" }\n").unwrap();
    assert!(m.services.is_empty(), "{:?}", m.services);
}

#[test]
fn windows_device_names_are_refused() {
    for name in ["con", "nul", "com1", "lpt9", "aux"] {
        let text = HEAD.replace("\"demo\"", &format!("\"{name}\""));
        let problems = parse(&text, "plugin.toml").unwrap_err();
        assert!(
            problems
                .iter()
                .any(|p| p.message.contains("Windows device name")),
            "{name}: {problems:?}"
        );
    }
    let fine = HEAD.replace("\"demo\"", "\"console\"");
    assert!(parse(&fine, "plugin.toml").is_ok());
    assert!(h7_manifest::valid_name("com10"));
    assert!(!h7_manifest::valid_name("com1"));
}

#[test]
fn the_registry_index_takes_schemas_1_and_2_only() {
    let m = read("").unwrap();
    assert!(index_entry(&m).unwrap_err().contains("schema 3"));
    let two = "schema = 2\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n[h7]\napi = \"^1\"\n";
    assert!(index_entry(&parse(two, "plugin.toml").unwrap()).is_ok());
}
