//! `h7-server bug` (`h7 bug`) on a home with a planted crash, secrets and
//! a user name: the report has only its allowlisted sections, none of the
//! secrets or the name, and says what it redacted.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::json;

const NAME: &str = "Zorblax";
const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
/// A config value the scrubber would not know as a secret.
const VALUE: &str = "quokka-model-7";
/// A line of a private key's body.
const KEY_LINE: &str = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo";

fn bug(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_h7-server"));
    command
        .arg("bug")
        .args(args)
        .env("H7_HOME", home)
        .env("PATH", "")
        .env_remove("USER")
        .env_remove("USERNAME");
    command.output().unwrap()
}

fn planted() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    fs::create_dir_all(home.join("crashes")).unwrap();
    let crash = json!({
        "v": 1,
        "id": "20260101T000000Z-000000001-0000000042-000000",
        "at": "2026-01-01T00:00:00Z",
        "component": "server",
        "kind": "panic",
        "recovered": true,
        "version": "0.2.1",
        "protocol": 6,
        "os": "linux",
        "arch": "x86_64",
        "thread": "tokio-runtime-worker",
        "message": format!("cannot read /home/{NAME}/proj/x with token {TOKEN}"),
        "location": "server/h7-server/src/hub.rs:1:1",
        "backtrace": [format!("at /home/{NAME}/.cargo/registry/x.rs:1")],
    });
    fs::write(
        home.join("crashes/server-20260101T000000Z-000000001-0000000042-000000.json"),
        crash.to_string(),
    )
    .unwrap();
    // No claude key and an empty PATH: no claude is ever run.
    fs::write(
        home.join("config.toml"),
        format!(
            "model = \"{VALUE}\"\n[motion]\nreduced = true\n[plugins.x]\ntoken = \"{TOKEN}\"\n"
        ),
    )
    .unwrap();
    // The name only in the crash's paths; a key that starts far above the
    // last 300 lines; the config's value and the home repeated.
    let mut log = vec![
        format!("1 started by {NAME}"),
        "-----BEGIN OPENSSH PRIVATE KEY-----".into(),
    ];
    log.extend((0..400).map(|_| KEY_LINE.to_string()));
    log.push("-----END OPENSSH PRIVATE KEY-----".into());
    log.push(format!("2 model {VALUE}"));
    log.push(format!("3 listening in {}", home.display()));
    fs::write(home.join("server.log"), log.join("\n")).unwrap();
    temp
}

#[test]
fn a_report_has_its_sections_and_nothing_that_identifies_the_user() {
    let temp = planted();
    let out_file = temp.path().join("report.md");
    let out = bug(
        temp.path(),
        &["--with-log", "--out", out_file.to_str().unwrap()],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = fs::read_to_string(&out_file).unwrap();
    let titles: Vec<&str> = report
        .lines()
        .filter_map(|l| l.strip_prefix("## "))
        .collect();
    assert_eq!(
        titles,
        ["Versions", "Crash", "Plugins", "Config keys", "Server log"]
    );
    assert!(!report.contains(NAME), "{report}");
    assert!(!report.contains(TOKEN), "{report}");
    assert!(!report.contains("ghp_"), "{report}");
    assert!(!report.contains(VALUE), "{report}");
    assert!(!report.contains(KEY_LINE), "{report}");
    assert!(
        !report.contains(&temp.path().display().to_string()),
        "{report}"
    );
    assert!(report.contains("3 listening in <home>"), "{report}");
    // Config keys by name only.
    assert!(report.contains("\nmodel\n"), "{report}");
    assert!(report.contains("motion.reduced"), "{report}");
    assert!(report.contains("kind Panic"), "{report}");
    assert!(report.contains("claude not found"), "{report}");
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(said.contains("Redacted: "), "{said}");
    assert!(said.contains("<user>"), "{said}");
    assert!(said.contains("Nothing was sent"), "{said}");
}

#[test]
fn without_the_log_the_log_stays_out() {
    let temp = planted();
    let out_file = temp.path().join("report.md");
    let out = bug(temp.path(), &["--out", out_file.to_str().unwrap()]);
    assert!(out.status.success());
    let report = fs::read_to_string(&out_file).unwrap();
    assert!(!report.contains("## Server log"));
    assert!(!report.contains("started by"));
}

#[test]
fn the_newest_crash_is_reported_unless_another_is_asked_for() {
    let temp = planted();
    let newer = "20270101T000000Z-000000001-0000000042-000000";
    let crash = json!({
        "v": 1, "id": newer, "at": "2027-01-01T00:00:00Z", "component": "server",
        "kind": "unclean_exit", "recovered": false, "version": "0.2.1", "protocol": 6,
        "os": "linux", "arch": "x86_64", "thread": null, "message": "the newer one",
        "location": null, "backtrace": [],
    });
    fs::write(
        temp.path().join(format!("crashes/server-{newer}.json")),
        crash.to_string(),
    )
    .unwrap();
    let newest = temp.path().join("newest.md");
    assert!(
        bug(temp.path(), &["--out", newest.to_str().unwrap()])
            .status
            .success()
    );
    assert!(
        fs::read_to_string(&newest)
            .unwrap()
            .contains("the newer one")
    );
    let older = temp.path().join("older.md");
    let id = "20260101T000000Z-000000001-0000000042-000000";
    assert!(
        bug(
            temp.path(),
            &["--crash", id, "--out", older.to_str().unwrap()]
        )
        .status
        .success()
    );
    let text = fs::read_to_string(&older).unwrap();
    assert!(
        text.contains("kind Panic") && !text.contains("the newer one"),
        "{text}"
    );
}

#[cfg(unix)]
#[test]
fn a_report_is_the_owner_s_only() {
    use std::os::unix::fs::PermissionsExt;
    let temp = planted();
    let out_file = temp.path().join("report.md");
    assert!(
        bug(temp.path(), &["--out", out_file.to_str().unwrap()])
            .status
            .success()
    );
    let mode = fs::metadata(&out_file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn crashes_are_listed_and_picked_by_id() {
    let temp = planted();
    let out = bug(temp.path(), &["--list"]);
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(
        said.contains("20260101T000000Z-000000001-0000000042-000000"),
        "{said}"
    );
    assert!(said.contains("recovered"), "{said}");
    let out_file = temp.path().join("r.md");
    let missing = bug(
        temp.path(),
        &["--crash", "nope", "--out", out_file.to_str().unwrap()],
    );
    assert!(!missing.status.success());
    assert!(!out_file.exists(), "a failed report writes nothing");
}

#[test]
fn a_report_is_never_written_over_another() {
    let temp = planted();
    let out_file = temp.path().join("report.md");
    fs::write(&out_file, "mine").unwrap();
    let out = bug(temp.path(), &["--out", out_file.to_str().unwrap()]);
    assert!(!out.status.success());
    assert_eq!(fs::read_to_string(&out_file).unwrap(), "mine");
}
