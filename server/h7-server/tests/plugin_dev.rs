//! `h7-server plugin dev` and `h7-server plugin play` (`h7 plugin dev`,
//! `h7 plugin play`): a plugin folder loaded from where its author works
//! on it, and a playground with fake-claude scenarios.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant, SystemTime};

use h7_protocol::transport;
use serde_json::{Value, json};
use support::{Client, Reaped, Server};

fn plugin(parent: &Path, name: &str, code: &str) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!(
            "schema = 2\nname = \"{name}\"\nversion = \"0.1.0\"\n\
             description = \"a test plugin\"\nauthors = [\"test\"]\n[h7]\napi = \"^1\"\n"
        ),
    )
    .unwrap();
    save(&dir.join("init.luau"), code);
    dir
}

/// Writes `path` with a change time no earlier write had.
fn save(path: &Path, code: &str) {
    fs::write(path, code).unwrap();
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let later = SystemTime::now() + Duration::from_secs(5 + (nanos % 1000) as u64);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(later)
        .unwrap();
}

/// `h7-server plugin <args>` for H7 home `home`.
fn h7_plugin<S: AsRef<OsStr>>(home: &Path, args: &[S], env: &[(&str, &Path)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("plugin")
        .args(args)
        .env("H7_HOME", home)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .output()
        .unwrap()
}

async fn commands(client: &mut Client, cwd: &Path) -> Vec<String> {
    let listed = client
        .request(json!({"type":"commands.list","cwd":cwd}))
        .await
        .unwrap();
    (listed["commands"].as_array().unwrap().iter())
        .map(|c| c["name"].as_str().unwrap().to_string())
        .collect()
}

/// Asks for the command list until `wanted` says it is right.
async fn until_commands(client: &mut Client, cwd: &Path, wanted: impl Fn(&[String]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let names = commands(client, cwd).await;
        if wanted(&names) {
            return;
        }
        assert!(Instant::now() < deadline, "{names:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn has(name: &str) -> impl Fn(&[String]) -> bool + '_ {
    move |names| names.iter().any(|n| n == name)
}

#[tokio::test]
async fn saving_a_dev_plugin_reloads_it_and_off_unloads_it() {
    let server = Server::start();
    let code = server.temp.path().join("code");
    let hello = plugin(
        &code,
        "hello",
        r#"h7.command("hello-one", "One", function() end)"#,
    );
    let cwd = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    assert!(
        !commands(&mut client, &cwd)
            .await
            .contains(&"hello-one".into())
    );

    let done = h7_plugin(
        &server.home,
        &[OsStr::new("dev"), hello.as_os_str(), OsStr::new("--once")],
        &[],
    );
    let out = String::from_utf8_lossy(&done.stdout);
    assert!(
        done.status.success(),
        "{out}{}",
        String::from_utf8_lossy(&done.stderr)
    );
    assert!(out.starts_with("hello: loaded from "), "{out}");
    assert!(out.contains("check: ok"), "{out}");
    until_commands(&mut client, &cwd, has("hello-one")).await;

    // Saved: the server reloads it.
    save(
        &hello.join("init.luau"),
        r#"h7.command("hello-two", "Two", function() end)"#,
    );
    until_commands(&mut client, &cwd, |n| {
        has("hello-two")(n) && !has("hello-one")(n)
    })
    .await;

    // Added twice, it is listed once.
    h7_plugin(
        &server.home,
        &[OsStr::new("dev"), hello.as_os_str(), OsStr::new("--once")],
        &[],
    );
    let config = fs::read_to_string(server.home.join("config.toml")).unwrap();
    assert_eq!(config.matches("hello").count(), 1, "{config}");

    let done = h7_plugin(
        &server.home,
        &[OsStr::new("dev"), hello.as_os_str(), OsStr::new("--off")],
        &[],
    );
    assert!(done.status.success());
    until_commands(&mut client, &cwd, |n| !has("hello-two")(n)).await;
}

/// How many times `server.log` in `home` has `line`.
fn logged(home: &Path, line: &str) -> usize {
    fs::read_to_string(home.join("server.log"))
        .unwrap_or_default()
        .matches(line)
        .count()
}

/// Waits until `server.log` in `home` has `line` at least `times` times.
async fn until_logged(home: &Path, line: &str, times: usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while logged(home, line) < times {
        assert!(
            Instant::now() < deadline,
            "{line:?} logged {} times, not {times}:\n{}",
            logged(home, line),
            fs::read_to_string(home.join("server.log")).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// On 0.5.0 `plugin dev` printed "loaded" for a plugin `plugin new` made,
// but the v2 runtime never read `[plugins] dev`: it neither loaded nor
// reloaded any schema 3 plugin.
#[tokio::test]
async fn a_plugin_new_made_loads_from_its_dev_folder_and_reloads_on_save() {
    let server = Server::start();
    let code = server.temp.path().join("code");
    fs::create_dir_all(&code).unwrap();
    let made = Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .args(["plugin", "new", "hello", "--with", "ui"])
        .current_dir(&code)
        .env("H7_HOME", &server.home)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let hello = code.join("hello");
    let cwd = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    assert!(!commands(&mut client, &cwd).await.contains(&"hello".into()));

    let done = h7_plugin(
        &server.home,
        &[OsStr::new("dev"), hello.as_os_str(), OsStr::new("--once")],
        &[],
    );
    let out = String::from_utf8_lossy(&done.stdout);
    assert!(out.starts_with("hello: loaded from "), "{out}");
    until_commands(&mut client, &cwd, has("hello")).await;
    let loaded = "plugins v2: hello loaded";
    until_logged(&server.home, loaded, 1).await;

    // A saved file reloads it.
    let init = hello.join("src").join("init.luau");
    let code_now = fs::read_to_string(&init).unwrap();
    save(&init, &format!("{code_now}-- saved\n"));
    until_logged(&server.home, loaded, 2).await;

    // A saved manifest is read again: its new command is listed.
    let manifest = fs::read_to_string(hello.join("plugin.toml")).unwrap();
    save(
        &hello.join("plugin.toml"),
        &format!("{manifest}\n[commands.hello-again]\ndescription = \"Again\"\n"),
    );
    until_commands(&mut client, &cwd, has("hello-again")).await;
    until_logged(&server.home, loaded, 3).await;

    let done = h7_plugin(
        &server.home,
        &[OsStr::new("dev"), hello.as_os_str(), OsStr::new("--off")],
        &[],
    );
    assert!(done.status.success());
    until_commands(&mut client, &cwd, |n| {
        !has("hello")(n) && !has("hello-again")(n)
    })
    .await;
}

#[test]
fn check_errors_are_printed_with_their_place_and_the_plugin_still_loads() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let hello = plugin(temp.path(), "hello", "");
    // The manifest names another plugin.
    let manifest = fs::read_to_string(hello.join("plugin.toml")).unwrap();
    fs::write(
        hello.join("plugin.toml"),
        manifest.replace("name = \"hello\"", "name = \"other\""),
    )
    .unwrap();
    let done = h7_plugin(
        &home,
        &[OsStr::new("dev"), hello.as_os_str(), OsStr::new("--once")],
        &[],
    );
    let out = String::from_utf8_lossy(&done.stdout);
    assert_eq!(done.status.code(), Some(1), "{out}");
    assert!(out.contains("plugin.toml:"), "{out}");
    assert!(out.contains("the folder is \"hello\""), "{out}");
    let config = fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(
        config.contains("[plugins]") && config.contains("hello"),
        "{config}"
    );
}

#[test]
fn dev_refuses_a_folder_that_is_no_plugin_and_bad_arguments() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let done = h7_plugin(
        &home,
        &[
            OsStr::new("dev"),
            temp.path().as_os_str(),
            OsStr::new("--once"),
        ],
        &[],
    );
    assert_eq!(done.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&done.stderr).contains("no src/init.luau"));
    assert!(!home.join("config.toml").exists());
    for args in [
        &["dev"][..],
        &["dev", "a", "b"],
        &["dev", "a", "--once", "--off"],
        &["dev", "a", "--watch"],
    ] {
        assert_eq!(
            h7_plugin(&home, args, &[]).status.code(),
            Some(2),
            "{args:?}"
        );
    }
    let done = h7_plugin(&home, &["play", "--record"], &[]);
    assert_eq!(done.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&done.stderr).contains("not ready yet"));
}

#[tokio::test]
async fn play_renders_a_scenario_with_the_plugin_loaded() {
    let temp = tempfile::tempdir().unwrap();
    let hello = plugin(
        temp.path(),
        "hello",
        r#"h7.command("hello-play", "Play", function() end)"#,
    );
    let scenarios =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fake-claude/scenarios");
    let fake = support::fake_claude();
    let env = [
        ("H7_SCENARIOS", scenarios.as_path()),
        ("H7_FAKE_CLAUDE", fake.as_path()),
    ];
    let nowhere = temp.path().join("unused-home");

    let listed = h7_plugin(&nowhere, &["play", "--list"], &env);
    let listed = String::from_utf8_lossy(&listed.stdout);
    assert!(listed.lines().any(|l| l.starts_with("tools ")), "{listed}");

    let made = h7_plugin(
        &nowhere,
        &[
            OsStr::new("play"),
            hello.as_os_str(),
            OsStr::new("--json"),
            OsStr::new("--in"),
            temp.path().as_os_str(),
        ],
        &env,
    );
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let out = String::from_utf8_lossy(&made.stdout);
    let ground: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(ground["scenario"], "tools");
    assert!(!nowhere.exists(), "play leaves H7_HOME alone");
    let home = PathBuf::from(ground["home"].as_str().unwrap());
    let folder = PathBuf::from(ground["folder"].as_str().unwrap());
    // The playground's own Claude config folder, which h7 points CLAUDE_CONFIG_DIR at.
    let claude = PathBuf::from(ground["claude"].as_str().unwrap());
    assert!(claude.is_dir(), "{}", claude.display());
    let _server = Reaped(support::spawn(&home, &claude, &[]));
    let mut client = Client::connect(&transport::endpoint(&home)).await;
    client.hello().await;
    until_commands(&mut client, &folder, has("hello-play")).await;
    let opened = client
        .request(json!({"type":"session.open","cwd":folder}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"read it"}))
        .await
        .unwrap();
    let events = client.events_until("turn_ended").await;
    let shown = serde_json::to_string(&events).unwrap();
    assert!(shown.contains("Read"), "{shown}");
    assert!(shown.contains("h7 fixture"), "{shown}");
}
