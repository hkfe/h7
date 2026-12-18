//! `h7-server config`: reads and writes `config.toml` by key, keeping its
//! comments, and moves legacy plugin tables.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn config(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("config")
        .args(args)
        .env("H7_HOME", home)
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn get_set_unset_and_migrate() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    fs::create_dir_all(home.join("scripts").join("working")).unwrap();
    fs::write(home.join("scripts").join("discord.luau"), "").unwrap();
    let file = home.join("config.toml");
    fs::write(&file, "# mine\nmodel = 'opus'\n\n[working]\nevery_s = 3\n").unwrap();

    let got = config(home, &["get", "model"]);
    assert!(got.status.success());
    assert_eq!(out(&got).trim(), "\"opus\"");
    assert_eq!(config(home, &["get", "nope"]).status.code(), Some(1));

    assert!(
        config(home, &["set", "plugins.discord.client_id", "\"123\""])
            .status
            .success()
    );
    assert!(
        config(home, &["set", "plugins.discord.big", "true"])
            .status
            .success()
    );
    assert!(config(home, &["set", "effort", "high"]).status.success());
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("# mine\nmodel = 'opus'\n"), "{text}");
    assert!(
        text.contains("[plugins.discord]\nclient_id = \"123\"\nbig = true\n"),
        "{text}"
    );
    assert!(text.contains("effort = \"high\""), "{text}");
    assert!(
        config(home, &["unset", "plugins.discord.big"])
            .status
            .success()
    );
    assert!(!fs::read_to_string(&file).unwrap().contains("big"));

    let moved = config(home, &["migrate"]);
    assert!(moved.status.success(), "{moved:?}");
    assert!(out(&moved).contains("[working].every_s -> [plugins.working].every_s"));
    assert!(home.join("config.toml.bak").is_file());
    let got = config(home, &["get", "plugins.working.every_s"]);
    assert_eq!(out(&got).trim(), "3");

    // A file that does not parse is an error, and stays as it is.
    fs::write(&file, "model = \n").unwrap();
    let failed = config(home, &["set", "model", "x"]);
    assert!(!failed.status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), "model = \n");
    assert_eq!(config(home, &["bogus"]).status.code(), Some(2));
}
