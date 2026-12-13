//! Scripts against a real core session (with the fake `claude`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use h7_core::{Core, Event, Open, Session};
use h7_lua::{Output, Scripts};

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let dir = exe.parent().and_then(|d| d.parent()).expect("target dir");
    let path = dir.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
    assert!(
        path.exists(),
        "fake-claude is not built: run `cargo test --workspace`"
    );
    path
}

struct World {
    temp: tempfile::TempDir,
    scripts_dir: PathBuf,
    session: Session,
}

impl World {
    fn new() -> World {
        let temp = tempfile::tempdir().unwrap();
        let h7 = temp.path().join("h7");
        let scripts_dir = h7.join("scripts");
        fs::create_dir_all(&scripts_dir).unwrap();
        fs::write(
            h7.join("config.toml"),
            format!("claude = '{}'\n", fake_claude().display()),
        )
        .unwrap();
        let chat = temp.path().join("chat");
        fs::create_dir_all(&chat).unwrap();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures/text.jsonl");
        fs::copy(fixture, chat.join("fake-claude.jsonl")).unwrap();
        let core = Core::new(h7, temp.path().join("claude")).unwrap();
        let session = core.open(Open::New(chat)).unwrap();
        World {
            temp,
            scripts_dir,
            session,
        }
    }

    fn script(&self, name: &str, code: &str) {
        let path = self.scripts_dir.join(name);
        fs::write(&path, code).unwrap();
        // A distinct change time, even on coarse file systems.
        let later = SystemTime::now()
            + Duration::from_secs(fs::read_dir(&self.scripts_dir).unwrap().count() as u64);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
    }

    fn scripts(&self) -> Scripts {
        Scripts::load(vec![
            self.scripts_dir.clone(),
            self.temp.path().join("missing"),
        ])
    }
}

#[test]
fn a_command_registers_and_runs_with_its_args() {
    let world = World::new();
    world.script(
        "hello.luau",
        r#"h7.command("hello", "Say hello", function(args, ctx) ctx.notify("hello " .. args) end)"#,
    );
    let mut scripts = world.scripts();
    let commands = scripts.commands();
    assert_eq!(commands[0].name, "hello");
    assert_eq!(commands[0].description, "Say hello");
    assert_eq!(commands[0].script, "hello.luau");
    assert!(scripts.run_command("hello", "you", &world.session));
    assert!(!scripts.run_command("nope", "", &world.session));
    assert_eq!(scripts.take_output(), [Output::Notify("hello you".into())]);
    assert!(scripts.take_output().is_empty());
}

#[test]
fn handlers_hear_core_events_and_set_status_segments() {
    let world = World::new();
    world.script(
        "cost.luau",
        r#"h7.on("turn_ended", function(event, ctx) ctx.status(string.format("spent $%.2f", event.cost_usd)) end)
           h7.on("*", function(event, ctx) if event.type == "text" then ctx.notify(event.text) end end)"#,
    );
    let mut scripts = world.scripts();
    let turn = Event::TurnEnded {
        usage: serde_json::Value::Null,
        context_tokens: 1,
        context_window: 2,
        cost_usd: 0.5,
        duration_ms: 3,
        is_error: false,
    };
    scripts.dispatch(&turn, &world.session);
    scripts.dispatch(&Event::Text { text: "hi".into() }, &world.session);
    assert_eq!(scripts.status_segments(), ["spent $0.50"]);
    assert_eq!(scripts.take_output(), [Output::Notify("hi".into())]);
}

#[test]
fn errors_are_reported_and_other_scripts_still_load() {
    let world = World::new();
    world.script("a_broken.luau", "this is not lua");
    world.script(
        "b_fails.luau",
        r#"h7.command("boom", "Fails", function() error("kaboom") end)"#,
    );
    let mut scripts = world.scripts();
    assert_eq!(scripts.commands().len(), 1);
    scripts.run_command("boom", "", &world.session);
    let output = scripts.take_output();
    assert_eq!(output.len(), 2, "{output:?}");
    assert!(matches!(&output[0], Output::Error(e) if e.starts_with("script a_broken.luau")));
    assert!(matches!(&output[1], Output::Error(e) if e.contains("kaboom")));
}

#[test]
fn saving_a_script_reloads_it() {
    let world = World::new();
    world.script("one.luau", r#"h7.command("one", "First", function() end)"#);
    let mut scripts = world.scripts();
    assert!(!scripts.reload_if_changed());
    world.script(
        "one.luau",
        r#"h7.command("uno", "Renamed", function() end)"#,
    );
    assert!(scripts.reload_if_changed());
    let names: Vec<_> = scripts.commands().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["uno"]);
}

#[test]
fn ctx_session_sends_through_the_core() {
    let world = World::new();
    world.script(
        "ask.luau",
        r#"h7.command("ask", "Ask", function(args, ctx) ctx.session:send("question: " .. args) end)"#,
    );
    let mut scripts = world.scripts();
    let events = world.session.subscribe();
    scripts.run_command("ask", "why?", &world.session);
    assert_eq!(
        events.recv_timeout(Duration::from_secs(10)).unwrap(),
        Event::UserMessage {
            text: "question: why?".into()
        }
    );
    assert!(world.session.status().running);
}
