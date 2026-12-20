//! `h7-server config`: reads and writes `config.toml` by key, keeping its
//! comments.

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
fn get_set_and_unset() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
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

    // A table prints inline, and sets back as it was.
    let table = out(&config(home, &["get", "plugins.discord"]));
    assert_eq!(table.trim(), "{ client_id = \"123\" }");
    assert!(
        config(home, &["set", "plugins.discord", table.trim()])
            .status
            .success()
    );
    let got = config(home, &["get", "plugins.discord.client_id"]);
    assert_eq!(out(&got).trim(), "\"123\"");

    // A file that does not parse is an error, and stays as it is.
    fs::write(&file, "model = \n").unwrap();
    let failed = config(home, &["set", "model", "x"]);
    assert!(!failed.status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), "model = \n");
    assert_eq!(config(home, &["bogus"]).status.code(), Some(2));
}
