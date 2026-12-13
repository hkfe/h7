//! Scripts against a real core session (with the fake `claude`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use h7_core::{Core, Event, Open, Session};
use h7_lua::{Level, Scripts, Setup, UiPiece};
use h7_protocol::{Action, Color, PickOption, Span, Style};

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

fn pieces(scripts: &mut Scripts) -> Vec<UiPiece> {
    scripts
        .take_output()
        .into_iter()
        .map(|ui| ui.piece)
        .collect()
}

fn notice(text: &str) -> UiPiece {
    UiPiece::Notice {
        text: text.into(),
        level: Level::Info,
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
    assert!(scripts.run_command("hello", "you", Some(&world.session)));
    assert!(!scripts.run_command("nope", "", Some(&world.session)));
    assert_eq!(pieces(&mut scripts), [notice("hello you")]);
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
    scripts.dispatch(&turn, Some(&world.session));
    scripts.dispatch(&Event::Text { text: "hi".into() }, Some(&world.session));
    assert_eq!(scripts.status_segments(), ["spent $0.50"]);
    assert_eq!(
        pieces(&mut scripts),
        [
            UiPiece::Status {
                key: "cost.luau".into(),
                text: "spent $0.50".into(),
                style: None
            },
            notice("hi")
        ]
    );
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
    scripts.run_command("boom", "", Some(&world.session));
    let output = pieces(&mut scripts);
    assert_eq!(output.len(), 2, "{output:?}");
    let error = |piece: &UiPiece, part: &str| matches!(piece, UiPiece::Notice { text, level: Level::Error } if text.contains(part));
    assert!(error(&output[0], "script a_broken.luau"));
    assert!(error(&output[1], "kaboom"));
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
    scripts.run_command("ask", "why?", Some(&world.session));
    assert_eq!(
        events.recv_timeout(Duration::from_secs(10)).unwrap(),
        Event::UserMessage {
            text: "question: why?".into()
        }
    );
    assert!(world.session.status().running);
}

#[test]
fn built_in_commands_go_before_the_users_and_need_no_session() {
    let world = World::new();
    world.script(
        "mine.luau",
        r#"h7.command("model", "Mine", function(args, ctx) ctx.notify("mine") end)
           h7.command("other", "Other", function(args, ctx) ctx.notify("other") end)"#,
    );
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        builtin: Some(
            r#"h7.command("model", "Built in", function(args, ctx)
                 ctx.notify(ctx.session and "with a session" or "no session", "warn")
               end)"#,
        ),
        core: None,
    });
    let commands: Vec<_> = scripts
        .commands()
        .into_iter()
        .map(|c| (c.name, c.builtin, c.script))
        .collect();
    assert_eq!(
        commands,
        [
            ("model".to_string(), true, "builtin.luau".to_string()),
            ("model".to_string(), false, "mine.luau".to_string()),
            ("other".to_string(), false, "mine.luau".to_string()),
        ]
    );
    assert!(scripts.run_command("model", "", None));
    assert_eq!(
        pieces(&mut scripts),
        [UiPiece::Notice {
            text: "no session".into(),
            level: Level::Warn
        }]
    );
}

#[test]
fn ui_pieces_come_out_and_a_pick_hears_its_answer() {
    let world = World::new();
    world.script(
        "ui.luau",
        r#"h7.command("ui", "UI", function(args, ctx)
             ctx.status("busy", {fg = "green", bold = true})
             ctx.panel("todo", "Todo", {"plain", {"a ", {text = "b", style = {dim = true}}}})
             ctx.action("help")
             ctx.pick("Choose", {"one", {label = "two", description = "2"}}, function(index, ctx)
               ctx.notify("chose " .. tostring(index))
             end)
           end)"#,
    );
    let mut scripts = world.scripts();
    assert!(scripts.run_command("ui", "", None));
    let output = scripts.take_output();
    let shown: Vec<_> = output.iter().map(|ui| ui.piece.clone()).collect();
    assert_eq!(
        shown,
        [
            UiPiece::Status {
                key: "ui.luau".into(),
                text: "busy".into(),
                style: Some(Style {
                    fg: Some(Color::Green),
                    bold: Some(true),
                    ..Style::default()
                })
            },
            UiPiece::Panel {
                key: "todo".into(),
                title: "Todo".into(),
                lines: vec![
                    vec![Span {
                        text: "plain".into(),
                        style: None
                    }],
                    vec![
                        Span {
                            text: "a ".into(),
                            style: None
                        },
                        Span {
                            text: "b".into(),
                            style: Some(Style {
                                dim: Some(true),
                                ..Style::default()
                            })
                        }
                    ],
                ]
            },
            UiPiece::Action { name: Action::Help },
            UiPiece::Pick {
                title: "Choose".into(),
                options: vec![
                    PickOption {
                        label: "one".into(),
                        description: None
                    },
                    PickOption {
                        label: "two".into(),
                        description: Some("2".into())
                    }
                ]
            },
        ]
    );
    let pick_id = output[3].ui_id.clone();
    assert!(!scripts.reply("u-none", Some(0)));
    assert!(scripts.reply(&pick_id, Some(1)));
    assert_eq!(pieces(&mut scripts), [notice("chose 2")]);
    assert!(!scripts.reply(&pick_id, None), "a pick is answered once");
}

#[test]
fn a_bad_action_or_level_is_a_script_error() {
    let world = World::new();
    world.script(
        "bad.luau",
        r#"h7.command("bad", "Bad", function(args, ctx) ctx.action(args) end)"#,
    );
    let mut scripts = world.scripts();
    scripts.run_command("bad", "dance", None);
    assert!(matches!(
        &pieces(&mut scripts)[..],
        [UiPiece::Notice {
            level: Level::Error,
            ..
        }]
    ));
}
