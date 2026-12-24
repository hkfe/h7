#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::*;
use crate::plugins_v2::{Ran, Runtime};

/// The script both H7 and the H7Test mock run (see its header). It is
/// read, not embedded: h7-server embeds only the default plugins.
fn conformance() -> String {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../h7-lua/tests/plugins_conformance.luau"
    );
    fs::read_to_string(path).unwrap()
}

const TARGET: &str = r#"schema = 3
name = "target"
version = "0.5.0"
description = "d"

[services]
input = "^2.0"
secrets = "^2.0"

[settings.count]
type = "bool"
default = true
title = "Count"

[settings.mode]
type = "enum"
values = ["fast", "full"]
default = "fast"

[settings.remote]
type = "string"
default = "origin"
optional = true

[settings.tags]
type = "list"
item = "string"
optional = true

[settings.token]
type = "string"
secret = true
optional = true

[keys.panel]
description = "panel"
keys = ["ctrl+g"]
"#;

const CONF: &str = r#"schema = 3
name = "conf"
version = "0.5.0"
description = "d"

[services]
input = "^2.0"
tasks = "^2.0"
log = "^2.0"
plugins = { version = "^2.0", scopes = ["manage"] }

[load]
eager = true

[commands.confstep]
description = "confstep"
"#;

const CONFIG: &str = r#"[plugins.target]
mode = "full"

[approvals]
allow = [
  { rule = "mcp__h7__target_status", by = "install:target" },
  { rule = "mcp__h7__target_log", by = "install:target" },
]
"#;

fn folder(home: &Path, name: &str, manifest: &str, init: &str) {
    let dir = home.join("scripts").join(name);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("plugin.toml"), manifest).unwrap();
    fs::write(dir.join("src/init.luau"), init).unwrap();
}

fn home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    folder(home, "target", TARGET, "");
    folder(home, "conf", CONF, &conformance());
    fs::write(home.join("config.toml"), CONFIG).unwrap();
    fs::write(
        home.join("consent.toml"),
        "[plugins.conf]\nversion = \"0.5.0\"\nitems = [\"plugins\", \"plugins:manage\"]\n\n\
         [plugins.target]\nversion = \"0.5.0\"\nitems = [\"secrets\"]\n",
    )
    .unwrap();
    dir
}

/// Runs the script's steps, one /confstep at a time, each until its task
/// ran: the line it ended with.
fn steps(runtime: &Runtime) -> String {
    let mut pumped = BTreeMap::new();
    let since = Instant::now();
    loop {
        let ran = runtime.run_command("confstep", "", 1);
        for _ in 0..3 {
            runtime.inner.pump(&mut pumped);
            std::thread::sleep(Duration::from_millis(5));
        }
        let lines: Vec<String> = (runtime.inner.log.lines("conf").into_iter())
            .map(|l| format!("{:?} {}", l.level, l.message))
            .collect();
        let book: Vec<String> = (runtime.inner.state().plugins.get("conf"))
            .map(|p| p.book.log().iter().map(|l| l.text.clone()).collect())
            .unwrap_or_default();
        assert_eq!(ran, Some(Ran::Done), "{lines:?} {book:?}");
        if let Some(line) = lines.iter().find_map(|l| l.split_once(" conformance")) {
            return format!("conformance{}", line.1);
        }
        assert!(since.elapsed() < Duration::from_secs(30), "{lines:?}");
    }
}

#[test]
fn h7_answers_the_conformance_script_as_the_mock_does() {
    let dir = home();
    let home = dir.path();
    let runtime = Runtime::start(Weak::new(), home);
    runtime.inner.extra.any_tier.store(true, Ordering::Relaxed);
    runtime.inner.load("conf");
    assert!(
        runtime.inner.state().plugins.contains_key("target"),
        "target was not read"
    );
    let line = steps(&runtime);
    assert_eq!(line, "conformance passed");
    // What the writes left in config.toml.
    let config = fs::read_to_string(home.join("config.toml")).unwrap();
    let lines: Vec<String> = (runtime.inner.log.lines("conf").into_iter())
        .map(|l| l.message)
        .collect();
    assert!(!config.contains("count"), "{config}\n{lines:?}");
    assert!(config.contains("remote = \"\""), "{config}");
    assert!(!config.contains("mcp__h7__target_status"), "{config}");
    assert!(config.contains("mcp__h7__target_log"), "{config}");
    assert!(!config.contains("target.panel"), "{config}");
}

#[test]
fn a_plugin_that_is_not_official_is_refused() {
    let dir = home();
    let home = dir.path();
    let runtime = Runtime::start(Weak::new(), home);
    runtime.inner.load("conf");
    // Unverified here: every call throws h7/scope_denied, and the script
    // stops at the first one it does not catch.
    let line = steps(&runtime);
    assert!(line.contains("h7/scope_denied"), "{line}");
    assert_eq!(
        fs::read_to_string(home.join("config.toml")).unwrap(),
        CONFIG
    );
}

#[test]
fn the_form_names_every_rule_of_a_setting() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    folder(
        home,
        "rich",
        "schema = 3\nname = \"rich\"\nversion = \"0.1.0\"\ndescription = \"d\"\n\
         [services]\ninput = \"^2.0\"\n\
         [settings.n]\ntype = \"int\"\ndefault = 3\nmin = 1\nmax = 9\ngroup = \"G\"\nadvanced = true\nhelp = \"h\"\n\
         [settings.name]\ntype = \"string\"\ndefault = \"x\"\npattern = \"^[a-z]+$\"\nmin_len = 1\nmax_len = 8\n\
         [settings.dir]\ntype = \"path\"\noptional = true\ndir = true\nmust_exist = true\n\
         [settings.picks]\ntype = \"list\"\nitem = { type = \"enum\", values = [\"a\", \"b\"] }\ndefault = []\nunique = true\nmax_items = 2\n",
        "",
    );
    let m = super::super::parse_manifest(&home.join("scripts/rich")).unwrap();
    fs::write(
        home.join("config.toml"),
        "[plugins.rich]\nn = 99\nname = \"ok\"\n",
    )
    .unwrap();
    let form = form(home, &m);
    let by_key = |key: &str| {
        (form["Fields"].as_array().unwrap().iter())
            .find(|f| f["Key"] == key)
            .unwrap()
            .clone()
    };
    let n = by_key("n");
    assert_eq!(
        (
            &n["Min"],
            &n["Max"],
            &n["Group"],
            &n["Advanced"],
            &n["Help"]
        ),
        (&json!(1), &json!(9), &json!("G"), &json!(true), &json!("h"))
    );
    // 99 is out of bounds: the plugin reads the default, so no value.
    assert_eq!((&n["Value"], &n["IsSet"]), (&J::Null, &json!(false)));
    let name = by_key("name");
    assert_eq!(name["Pattern"], json!("^[a-z]+$"));
    assert_eq!((&name["MinLen"], &name["MaxLen"]), (&json!(1), &json!(8)));
    assert_eq!(
        (&name["Value"], &name["IsSet"]),
        (&json!("ok"), &json!(true))
    );
    let d = by_key("dir");
    assert_eq!((&d["Dir"], &d["MustExist"]), (&json!(true), &json!(true)));
    let picks = by_key("picks");
    assert_eq!(picks["Item"]["Type"], json!("enum"));
    assert_eq!(picks["Item"]["Choices"][1]["Value"], json!("b"));
    assert_eq!(
        (&picks["Unique"], &picks["MaxItems"]),
        (&json!(true), &json!(2))
    );
    assert_eq!(picks["Default"], json!([]));
    assert_eq!(form["Rev"], json!(config::rev(home).unwrap().as_str()));
}

#[test]
fn a_value_equal_to_the_default_is_removed() {
    let dir = home();
    let home = dir.path();
    let m = super::super::parse_manifest(&home.join("scripts/target")).unwrap();
    let rev = || config::rev(home).unwrap().as_str().to_string();
    let values = |v: J| v.as_object().unwrap().clone();
    save(home, &m, &values(json!({ "count": false })), &rev(), &[]).unwrap();
    let text = fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(text.contains("count = false"), "{text}");
    save(home, &m, &values(json!({ "count": true })), &rev(), &[]).unwrap();
    let text = fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(!text.contains("count"), "{text}");
    let form = form(home, &m);
    let count = (form["Fields"].as_array().unwrap().iter())
        .find(|f| f["Key"] == "count")
        .unwrap()
        .clone();
    assert_eq!(
        (&count["Value"], &count["IsSet"]),
        (&J::Null, &json!(false))
    );
}
