//! Scripts against a real core session (with the fake `claude`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use h7_core::{Core, Event, Open, Session};
use h7_lua::{KeyBinding, Level, Scripts, SessionInfo, Setup, Size, UiPiece};
use h7_protocol::{
    Action, Anim, AnimKind, PickOption, ScreenView, Span, Style, Transition, TransitionKind,
};

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let dir = exe
        .ancestors()
        .find(|d| {
            d.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        })
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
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
        let core = Core::new(
            h7,
            temp.path().join("claude"),
            std::sync::Arc::new(h7_claude::ClaudeOnly),
        )
        .unwrap();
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
fn only_a_handler_of_its_own_kind_hears_agent_event_or_deltas() {
    let world = World::new();
    world.script(
        "nested.luau",
        r#"h7.on("agent_event", function(event, ctx) ctx.notify("nested " .. event.event.type) end)
           h7.on("*", function(event, ctx) ctx.notify("star " .. event.type) end)"#,
    );
    let mut scripts = world.scripts();
    let nested = serde_json::json!({
        "type": "agent_event", "agent_id": "a1", "index": 0,
        "event": {"type": "text", "text": "hi"},
    });
    scripts.dispatch(&nested, Some(&world.session));
    let delta = serde_json::json!({"type": "text_delta", "text": "h"});
    scripts.dispatch(&delta, Some(&world.session));
    scripts.dispatch(&Event::Text { text: "hi".into() }, Some(&world.session));
    assert_eq!(
        pieces(&mut scripts),
        [notice("nested text"), notice("star text")]
    );
    let (star, kinds) = scripts.wants();
    assert!(star);
    assert_eq!(kinds.into_iter().collect::<Vec<_>>(), ["agent_event"]);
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
    assert_eq!(
        pieces(&mut scripts),
        [
            UiPiece::Status {
                key: "cost.luau".into(),
                text: "spent $0.50".into(),
                style: None,
                spans: None,
                slot: None,
            },
            notice("hi")
        ]
    );
}

// A script that fails part-way leaves nothing behind: what it registered
// before the error goes, and what it replaced comes back.
#[test]
fn a_script_that_fails_while_loading_registers_nothing() {
    let world = World::new();
    world.script(
        "a_first.luau",
        r#"h7.command("hello", "Mine", function() end)
h7.key("ctrl+k", "First", function() end)"#,
    );
    world.script(
        "b_half.luau",
        r##"h7.command("half", "Half", function() end)
h7.command("hello", "Taken over", function() end)
h7.key("ctrl+k", "Taken over", function() end)
h7.key("ctrl+j", "Half", function() end)
h7.on("user", function(_, ctx) ctx.notify("heard") end)
h7.theme("half", { bg = "#000000" })
error("broken")"##,
    );
    let mut scripts = world.scripts();
    let output = pieces(&mut scripts);
    assert!(
        output
            .iter()
            .any(|p| matches!(p, UiPiece::Notice { text, .. } if text.contains("broken"))),
        "{output:?}"
    );
    let commands: Vec<_> = (scripts.commands().into_iter())
        .map(|c| (c.name, c.description))
        .collect();
    assert_eq!(commands, [("hello".to_string(), "Mine".to_string())]);
    let lasting: Vec<UiPiece> = scripts.lasting().into_iter().map(|u| u.piece).collect();
    let keys = lasting
        .iter()
        .find_map(|p| match p {
            UiPiece::Keys { bindings } => Some(bindings.clone()),
            _ => None,
        })
        .unwrap();
    let keys: Vec<_> = keys
        .iter()
        .map(|b| (b.key.as_str(), b.description.as_str()))
        .collect();
    assert_eq!(keys, [("ctrl+k", "First")]);
    assert!(
        lasting
            .iter()
            .any(|p| matches!(p, UiPiece::Theme { name, .. } if name.is_empty())),
        "{lasting:?}"
    );
    let user = h7_protocol::Event::User {
        text: "hi".into(),
        send_id: None,
        context: vec![],
    };
    scripts.dispatch(&user, Some(&world.session));
    assert_eq!(pieces(&mut scripts), []);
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
            text: "question: why?".into(),
            send_id: None,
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
        ..Setup::default()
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
                    fg: Some("green".into()),
                    bold: Some(true),
                    ..Style::default()
                }),
                spans: None,
                slot: None,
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
            UiPiece::Action {
                name: Action::Help,
                arg: None,
                session_id: None,
                back: None,
            },
            UiPiece::Pick {
                title: "Choose".into(),
                options: vec![
                    PickOption {
                        label: "one".into(),
                        description: None,
                        current: None,
                    },
                    PickOption {
                        label: "two".into(),
                        description: Some("2".into()),
                        current: None,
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

fn size() -> Size {
    Size {
        columns: 80,
        rows: 24,
    }
}

fn span(text: &str, style: Option<Style>) -> Span {
    Span {
        text: text.into(),
        style,
    }
}

#[test]
fn a_theme_and_keys_last_and_a_bound_key_runs_its_script() {
    let world = World::new();
    world.script(
        "look.luau",
        r##"h7.theme("ember", {accent = "#ff8f40", user_bg = "#2a1d13"})
           h7.key("ctrl+b", "agents", function(ctx)
             ctx.notify(string.format("%dx%d", ctx.size.columns, ctx.size.rows))
           end)
           h7.key("idle", "screensaver", function(ctx) end, {after_ms = 300000})"##,
    );
    let mut scripts = world.scripts();
    let lasting: Vec<UiPiece> = scripts.lasting().into_iter().map(|ui| ui.piece).collect();
    let UiPiece::Theme { name, colors } = &lasting[0] else {
        panic!("no theme: {lasting:?}");
    };
    assert_eq!(name, "ember");
    assert_eq!(colors["accent"], "#ff8f40");
    assert_eq!(colors["user_bg"], "#2a1d13");
    // No motion script: an empty motion, the client's own.
    assert!(
        matches!(&lasting[1], UiPiece::Motion { tokens, presets, .. } if tokens.is_empty() && presets.is_empty())
    );
    assert_eq!(
        lasting[2],
        UiPiece::Keys {
            bindings: vec![
                KeyBinding {
                    key: "ctrl+b".into(),
                    description: "agents".into(),
                    after_ms: None,
                    action: Some("look.agents".into()),
                },
                KeyBinding {
                    key: "idle".into(),
                    description: "screensaver".into(),
                    after_ms: Some(300000),
                    action: None,
                },
            ]
        }
    );
    assert!(scripts.key("ctrl+b", None, size()));
    assert!(!scripts.key("ctrl+q", None, size()));
    assert_eq!(pieces(&mut scripts), [notice("80x24")]);
}

#[test]
fn a_screen_takes_keys_and_ticks_until_it_is_closed() {
    let world = World::new();
    world.script(
        "screen.luau",
        r##"local n = 0
           local function draw(ctx)
             ctx.screen("board", {"n = " .. n}, {
               view = {agent_id = "toolu_1"},
               hint = {{text = "esc", fg = "accent"}, " back"},
               tick_ms = 330,
               on_key = function(key, ctx)
                 if key == "esc" then ctx.close("board") return end
                 n = n + 1
                 draw(ctx)
               end,
             })
           end
           h7.key("f2", "board", draw)"##,
    );
    let mut scripts = world.scripts();
    assert!(scripts.key("f2", None, size()));
    let accent = Some(Style {
        fg: Some("accent".into()),
        ..Style::default()
    });
    let screen = |n: u32| UiPiece::Screen {
        key: "board".into(),
        lines: vec![vec![span(&format!("n = {n}"), None)]],
        view: Some(ScreenView {
            agent_id: "toolu_1".into(),
        }),
        hint: Some(vec![span("esc", accent.clone()), span(" back", None)]),
        tick_ms: Some(330),
        transition: None,
    };
    assert_eq!(pieces(&mut scripts), [screen(0)]);
    assert!(scripts.view_key("board", "tick", None, size()));
    assert!(scripts.view_key("board", "down", None, size()));
    assert_eq!(pieces(&mut scripts), [screen(1), screen(2)]);
    assert!(scripts.view_key("board", "esc", None, size()));
    assert_eq!(
        pieces(&mut scripts),
        [UiPiece::Close {
            key: "board".into()
        }]
    );
    assert!(!scripts.view_key("board", "down", None, size()));
}

#[test]
fn popups_labels_spans_and_actions() {
    let world = World::new();
    world.script(
        "bits.luau",
        r##"h7.command("bits", "Bits", function(args, ctx)
             ctx.popup("tasks", {title = "tasks", right = "3/14", footer = "esc close", width = 76,
               lines = {{{text = "⠴", fg = "#ff8f40", spin = true}, " parse argv"}},
               transition = {kind = "fade", ms = 120, first_only = true}},
               function(key, ctx) ctx.close("tasks") end)
             ctx.label("t3", "parsing argv", {anim = {kind = "fade", ms = 240, ease = "enter"}})
             ctx.status({"2/5 tasks", {text = "  ctrl+t", fg = "t3"}})
             ctx.action("open_agent", "toolu_1")
           end)"##,
    );
    let mut scripts = world.scripts();
    assert!(scripts.run_command("bits", "", None));
    let spinner = Style {
        fg: Some("#ff8f40".into()),
        spin: Some(true),
        ..Style::default()
    };
    let faint = Style {
        fg: Some("t3".into()),
        ..Style::default()
    };
    assert_eq!(
        pieces(&mut scripts),
        [
            UiPiece::Popup {
                key: "tasks".into(),
                title: "tasks".into(),
                right: Some("3/14".into()),
                footer: Some("esc close".into()),
                lines: vec![vec![span("⠴", Some(spinner)), span(" parse argv", None)]],
                width: Some(76),
                transition: Some(Transition {
                    kind: TransitionKind::Fade,
                    ms: 120,
                    ease: None,
                    first_only: Some(true),
                }),
            },
            UiPiece::Label {
                target: "t3".into(),
                text: "parsing argv".into(),
                style: Some(Style {
                    anim: Some(Anim {
                        kind: Some(AnimKind::Fade),
                        ms: Some(240),
                        ease: Some("enter".into()),
                        ..Anim::default()
                    }),
                    ..Style::default()
                }),
            },
            UiPiece::Status {
                key: "bits.luau".into(),
                text: "2/5 tasks  ctrl+t".into(),
                style: None,
                spans: Some(vec![span("2/5 tasks", None), span("  ctrl+t", Some(faint))]),
                slot: None,
            },
            UiPiece::Action {
                name: Action::OpenAgent,
                arg: Some("toolu_1".into()),
                session_id: None,
                back: None,
            },
        ]
    );
    assert!(scripts.view_key("tasks", "esc", None, size()));
}

#[test]
fn config_and_sessions_are_readable() {
    let world = World::new();
    let home = world.temp.path().join("h7");
    let config = fs::read_to_string(home.join("config.toml")).unwrap();
    fs::write(
        home.join("config.toml"),
        format!("{config}[thinking]\nsummary = 'off'\n"),
    )
    .unwrap();
    world.script(
        "read.luau",
        r#"h7.command("read", "Read", function(args, ctx)
             local list = h7.sessions()
             ctx.notify(tostring(h7.config("thinking.summary")) .. " " .. tostring(h7.config("nope"))
               .. " " .. #list .. " " .. tostring(list[1].waiting))
           end)"#,
    );
    let core = h7_core::Core::new(
        home,
        world.temp.path().join("claude"),
        std::sync::Arc::new(h7_claude::ClaudeOnly),
    )
    .unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        core: Some(std::sync::Arc::new(core)),
        sessions: Some(std::sync::Arc::new(|| {
            vec![SessionInfo {
                session_id: "s1".into(),
                chat_id: None,
                cwd: "here".into(),
                model: None,
                mode: "default".into(),
                busy: true,
                waiting: true,
                attached_clients: 1,
                ..SessionInfo::default()
            }]
        })),
        ..Setup::default()
    });
    scripts.run_command("read", "", None);
    assert_eq!(pieces(&mut scripts), [notice("off nil 1 true")]);
}

#[test]
fn a_bundled_script_is_replaced_by_the_users_or_turned_off() {
    let world = World::new();
    world.script(
        "mine.luau",
        r#"h7.command("b", "Mine", function(args, ctx) ctx.notify("mine") end)"#,
    );
    let load = |disabled: Vec<String>| {
        Scripts::load_with(Setup {
            dirs: vec![world.scripts_dir.clone()],
            bundled: vec![
                ("mine.luau", r#"h7.command("b", "Bundled", function() end)"#),
                ("other.luau", r#"h7.command("o", "Other", function() end)"#),
            ],
            disabled,
            ..Setup::default()
        })
    };
    let names = |scripts: &Scripts| -> Vec<(String, String)> {
        scripts
            .commands()
            .into_iter()
            .map(|c| (c.name, c.description))
            .collect()
    };
    let scripts = load(vec![]);
    assert_eq!(
        names(&scripts),
        [("o".into(), "Other".into()), ("b".into(), "Mine".into())]
    );
    let scripts = load(vec!["other".into()]);
    assert_eq!(names(&scripts), [("b".to_string(), "Mine".to_string())]);
}

#[test]
fn a_script_requires_another_which_loads_first_and_once() {
    let world = World::new();
    // `a_user` sorts first, but needs `z_lib`: z_lib loads first.
    world.script(
        "a_user.luau",
        r#"local lib = h7.require("z_lib")
           h7.command("twice", "Doubles", function(args, ctx) ctx.notify(tostring(lib.double(21))) end)
           h7.require("z_lib.luau")"#,
    );
    world.script(
        "z_lib.luau",
        r#"local lib = {}
           function lib.double(n) return n * 2 end
           h7.command("lib", "From the library", function() end)
           return lib"#,
    );
    let mut scripts = world.scripts();
    let commands: Vec<_> = scripts
        .commands()
        .into_iter()
        .map(|c| (c.name, c.script))
        .collect();
    assert_eq!(
        commands,
        [
            ("lib".to_string(), "z_lib.luau".to_string()),
            ("twice".to_string(), "a_user.luau".to_string())
        ]
    );
    scripts.run_command("twice", "", None);
    assert_eq!(pieces(&mut scripts), [notice("42")]);
}

#[test]
fn a_bundled_module_is_required_by_its_name_and_a_users_replaces_it() {
    let world = World::new();
    world.script(
        "user.luau",
        r#"local m = h7.require("lib")
           h7.command("which", "", function(_, ctx) ctx.notify(m.name) end)"#,
    );
    let load = || {
        Scripts::load_with(Setup {
            dirs: vec![world.scripts_dir.clone()],
            bundled: vec![("lib.luau", r#"return { name = "bundled" }"#)],
            ..Setup::default()
        })
    };
    let mut scripts = load();
    scripts.run_command("which", "", None);
    assert_eq!(pieces(&mut scripts), [notice("bundled")]);
    world.script("lib.luau", r#"return { name = "mine" }"#);
    let mut scripts = load();
    scripts.run_command("which", "", None);
    assert_eq!(pieces(&mut scripts), [notice("mine")]);
}

#[test]
fn a_missing_turned_off_or_broken_dependency_is_a_clear_notice() {
    let world = World::new();
    world.script("a.luau", r#"h7.require("nowhere")"#);
    world.script("b.luau", r#"h7.require("off")"#);
    world.script("c.luau", r#"h7.require("broken")"#);
    world.script("d.luau", r#"h7.require("e")"#);
    world.script("e.luau", r#"h7.require("d")"#);
    world.script(
        "fine.luau",
        r#"h7.command("fine", "Still loads", function() end)"#,
    );
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        bundled: vec![
            ("off.luau", "return {}"),
            ("broken.luau", "error('no luck')"),
        ],
        disabled: vec!["off".into()],
        ..Setup::default()
    });
    let errors: Vec<String> = pieces(&mut scripts)
        .into_iter()
        .map(|p| match p {
            UiPiece::Notice {
                text,
                level: Level::Error,
            } => text,
            other => panic!("not an error notice: {other:?}"),
        })
        .collect();
    // Bundled scripts load first: the broken one says why.
    assert_eq!(errors[0], "script broken.luau: broken.luau:1: no luck");
    assert_eq!(
        errors[1..],
        [
            "script a.luau: needs the nowhere plugin, which is missing (no nowhere.luau or nowhere/init.luau)",
            "script b.luau: needs the off plugin, which is turned off (plugins.disabled in config.toml)",
            "script c.luau: needs the broken plugin, which failed to load",
            "script e.luau: plugins need each other in a cycle: d -> e -> d",
            "script d.luau: needs the e plugin, which failed to load",
        ]
    );
    let names: Vec<_> = scripts.commands().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["fine"]);
}

#[test]
fn motion_is_kept_with_the_theme_and_its_spans_animate() {
    let world = World::new();
    world.script(
        "moves.luau",
        r##"h7.motion({
               tokens = {fast = 100, normal = 200},
               easings = {standard = {0.4, 0, 0.2, 1}},
               presets = {pulse = {kind = "pulse", ms = 1200, to = "gold", ease = "sine", strength = 0.5}},
               reduced = true,
             })
             h7.command("glow", "", function(_, ctx)
               ctx.status({{text = "2 waiting", fg = "accent", anim = {preset = "pulse", ["loop"] = false}}})
             end)"##,
    );
    let mut scripts = world.scripts();
    let lasting: Vec<UiPiece> = scripts.lasting().into_iter().map(|u| u.piece).collect();
    let pulse = Anim {
        kind: Some(AnimKind::Pulse),
        ms: Some(1200),
        to: Some("gold".into()),
        ease: Some("sine".into()),
        strength: Some(0.5),
        ..Anim::default()
    };
    // No theme script: an empty theme, the client's own.
    assert_eq!(
        lasting[0],
        UiPiece::Theme {
            name: String::new(),
            colors: Default::default(),
        }
    );
    assert_eq!(
        lasting[1],
        UiPiece::Motion {
            tokens: [("fast".into(), 100), ("normal".into(), 200)].into(),
            easings: [("standard".into(), [0.4, 0.0, 0.2, 1.0])].into(),
            presets: [("pulse".into(), pulse)].into(),
            reduced: true,
            fps: None,
        }
    );
    assert!(matches!(lasting[2], UiPiece::Keys { .. }));
    scripts.run_command("glow", "", None);
    let UiPiece::Status { spans, .. } = &pieces(&mut scripts)[0] else {
        panic!("no status")
    };
    let anim = spans.as_ref().unwrap()[0]
        .style
        .as_ref()
        .unwrap()
        .anim
        .clone();
    assert_eq!(
        anim,
        Some(Anim {
            preset: Some("pulse".into()),
            looping: Some(false),
            ..Anim::default()
        })
    );
}

#[test]
fn plugin_folders_load_their_init_and_require_their_modules() {
    let world = World::new();
    let plugins = world.temp.path().join("plugins");
    let lib = plugins.join("lib");
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join("init.luau"),
        r#"local util = h7.require("lib/util")
           return { name = "lib " .. util.word }"#,
    )
    .unwrap();
    fs::write(lib.join("util.luau"), r#"return { word = "folder" }"#).unwrap();
    fs::write(lib.join("plugin.toml"), "name = \"lib\"\n").unwrap();
    // Not a plugin: no init.luau.
    fs::create_dir_all(plugins.join("loose")).unwrap();
    fs::write(plugins.join("loose").join("x.luau"), "error('never')").unwrap();
    world.script(
        "user.luau",
        r#"local m = h7.require("lib")
           h7.command("which", "", function(_, ctx) ctx.notify(m.name) end)"#,
    );
    let load = |disabled: Vec<String>| {
        Scripts::load_with(Setup {
            dirs: vec![plugins.clone(), world.scripts_dir.clone()],
            disabled,
            ..Setup::default()
        })
    };
    let mut scripts = load(vec![]);
    assert_eq!(pieces(&mut scripts), []);
    scripts.run_command("which", "", None);
    assert_eq!(pieces(&mut scripts), [notice("lib folder")]);

    // plugins.disabled turns off a user's plugin too.
    let mut scripts = load(vec!["lib".into()]);
    assert_eq!(
        pieces(&mut scripts),
        [UiPiece::Notice {
            text: "script user.luau: needs the lib plugin, which is turned off (plugins.disabled in config.toml)".into(),
            level: Level::Error,
        }]
    );

    // In one folder, a loose script replaces a plugin folder.
    fs::write(
        plugins.join("lib.luau"),
        r#"return { name = "same folder" }"#,
    )
    .unwrap();
    let mut scripts = load(vec![]);
    scripts.run_command("which", "", None);
    assert_eq!(pieces(&mut scripts), [notice("same folder")]);
    fs::remove_file(plugins.join("lib.luau")).unwrap();

    // A later folder's script of the same name replaces the plugin.
    world.script("lib.luau", r#"return { name = "loose" }"#);
    let mut scripts = load(vec![]);
    scripts.run_command("which", "", None);
    assert_eq!(pieces(&mut scripts), [notice("loose")]);
}

#[test]
fn changing_a_plugin_folders_file_reloads() {
    let world = World::new();
    let plugins = world.temp.path().join("plugins");
    let hello = plugins.join("hello");
    fs::create_dir_all(&hello).unwrap();
    fs::write(hello.join("init.luau"), r#"h7.require("hello/words")"#).unwrap();
    let words = hello.join("words.luau");
    fs::write(&words, r#"h7.command("hi", "One", function() end)"#).unwrap();
    let mut scripts = Scripts::load(vec![plugins.clone()]);
    assert_eq!(scripts.commands()[0].script, "hello/words.luau");
    assert!(!scripts.reload_if_changed());
    fs::write(&words, r#"h7.command("hi", "Two", function() end)"#).unwrap();
    let later = SystemTime::now() + Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(&words)
        .unwrap()
        .set_modified(later)
        .unwrap();
    assert!(scripts.reload_if_changed());
    assert_eq!(scripts.commands()[0].description, "Two");
}

// `h7 plugin dev <dir>`: a plugin folder of its own, anywhere on disk. It
// replaces the installed plugin of the same name, whole (its other modules
// too), and saving any of its files reloads.
#[test]
fn a_dev_folder_replaces_the_installed_plugin_and_reloads_on_save() {
    let temp = tempfile::tempdir().unwrap();
    let plugins = temp.path().join("plugins");
    let installed = plugins.join("hello");
    fs::create_dir_all(&installed).unwrap();
    fs::write(installed.join("init.luau"), r#"h7.require("hello/old")"#).unwrap();
    fs::write(
        installed.join("old.luau"),
        r#"h7.command("hi", "Installed", function() end)"#,
    )
    .unwrap();
    let dev = temp.path().join("code").join("hello");
    fs::create_dir_all(&dev).unwrap();
    let words = dev.join("words.luau");
    fs::write(dev.join("init.luau"), r#"h7.require("hello/words")"#).unwrap();
    fs::write(&words, r#"h7.command("hi", "Dev one", function() end)"#).unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![plugins.clone()],
        dev: vec![dev.clone()],
        ..Setup::default()
    });
    let commands = scripts.commands();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert_eq!(commands[0].description, "Dev one");
    assert_eq!(commands[0].script, "hello/words.luau");
    assert!(!scripts.reload_if_changed());
    fs::write(&words, r#"h7.command("hi", "Dev two", function() end)"#).unwrap();
    let later = SystemTime::now() + Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(&words)
        .unwrap()
        .set_modified(later)
        .unwrap();
    assert!(scripts.reload_if_changed());
    assert_eq!(scripts.commands()[0].description, "Dev two");
    // A folder with no init.luau is no plugin, and changes nothing.
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![plugins],
        dev: vec![temp.path().join("code")],
        ..Setup::default()
    });
    assert_eq!(scripts.commands()[0].description, "Installed");
    assert!(!scripts.reload_if_changed());
}

// A dev folder in the layout of spec 13.1, what `h7 plugin migrate`
// writes: the code is in `src`, the manifest above it. This runtime
// treats it as it treats an installed plugin laid out so: it does not
// run it, and a save of its manifest is still seen.
#[test]
fn a_dev_folder_with_its_code_in_src_is_found_but_not_run() {
    let temp = tempfile::tempdir().unwrap();
    let dev = temp.path().join("code").join("hello");
    let src = dev.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("init.luau"), r#"h7.require("hello/words")"#).unwrap();
    fs::write(
        src.join("words.luau"),
        r#"h7.command("hi", "From src", function() end)"#,
    )
    .unwrap();
    let manifest = dev.join("plugin.toml");
    fs::write(&manifest, "name = \"hello\"\nversion = \"0.1.0\"\n").unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dev: vec![dev.clone()],
        ..Setup::default()
    });
    assert!(scripts.commands().is_empty(), "{:?}", scripts.commands());
    assert!(!scripts.reload_if_changed());
    fs::write(
        &manifest,
        "schema = 2\nname = \"other\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let later = SystemTime::now() + Duration::from_secs(5);
    (fs::File::options().write(true).open(&manifest).unwrap())
        .set_modified(later)
        .unwrap();
    assert!(scripts.reload_if_changed());
    assert!(scripts.commands().is_empty(), "{:?}", scripts.commands());
}

// A JSON `null` or a missing (`None`) field reached Lua as mlua's NULL
// userdata, which is truthy, so `field or "default"` kept it and string
// functions failed on it (the agents dashboard's `invalid argument #1 to
// 'match'`). Both are `nil` now.
#[test]
fn a_json_null_or_a_missing_field_is_nil_in_lua() {
    #[derive(serde::Serialize)]
    struct Probe {
        kind: &'static str,
        gone: Option<String>,
        null: serde_json::Value,
        list: Vec<Option<u32>>,
    }
    let world = World::new();
    world.script(
        "probe.luau",
        r#"h7.on("probe", function(event, ctx)
          ctx.notify(type(event.gone) .. " " .. type(event.null) .. " " .. (event.gone or "default") .. " " .. #event.list)
        end)"#,
    );
    let mut scripts = world.scripts();
    let probe = Probe {
        kind: "probe",
        gone: None,
        null: serde_json::Value::Null,
        list: vec![Some(1)],
    };
    scripts.dispatch(&probe, Some(&world.session));
    assert_eq!(pieces(&mut scripts), [notice("nil nil default 1")]);
}

/// A stand-in for the server's model access: who is let, and the calls
/// started.
#[derive(Default)]
struct FakeModel {
    allowed: std::sync::Mutex<Vec<String>>,
    started: std::sync::Mutex<Vec<(u64, h7_core::Completion)>>,
}

impl FakeModel {
    fn access(self: &std::sync::Arc<Self>) -> h7_lua::ModelAccess {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        h7_lua::ModelAccess {
            allowed: std::sync::Arc::new(move |p: &h7_lua::PluginId| {
                a.allowed.lock().unwrap().contains(&p.name)
            }),
            allow: std::sync::Arc::new(move |p: &h7_lua::PluginId| {
                b.allowed.lock().unwrap().push(p.name.clone())
            }),
            start: std::sync::Arc::new(move |id, completion, _| {
                c.started.lock().unwrap().push((id, completion))
            }),
        }
    }
}

const ASKER: &str = r#"--! permissions: model
h7.command("ask", "Ask", function(args, ctx)
  h7.complete({ model = "haiku", prompt = args, max_tokens = 20 }, function(answer, ctx)
    ctx.notify(answer.text or ("no: " .. answer.error))
  end)
end)"#;

fn with_model(world: &World, model: &std::sync::Arc<FakeModel>) -> Scripts {
    Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        model: Some(model.access()),
        ..Setup::default()
    })
}

// Groundwork for item 8: h7.complete, for a plugin that declares the
// model permission, once the user lets it.
#[test]
fn h7_complete_needs_the_declared_permission() {
    let world = World::new();
    world.script(
        "sneaky.luau",
        &ASKER.replace("--! permissions: model\n", ""),
    );
    let model = std::sync::Arc::new(FakeModel::default());
    let mut scripts = with_model(&world, &model);
    assert!(scripts.run_command("ask", "hi", Some(&world.session)));
    let shown = pieces(&mut scripts);
    let UiPiece::Notice { text, level } = &shown[0] else {
        panic!("{shown:?}");
    };
    assert_eq!(*level, Level::Error);
    assert!(
        text.contains(
            "h7.complete is only for plugins that ask for the model: add `--! permissions: model` to sneaky.luau"
        ),
        "{text}"
    );
    assert!(model.started.lock().unwrap().is_empty());
}

#[test]
fn h7_complete_asks_the_user_once_then_answers() {
    let world = World::new();
    world.script("asker.luau", ASKER);
    let model = std::sync::Arc::new(FakeModel::default());
    let mut scripts = with_model(&world, &model);
    assert!(scripts.run_command("ask", "name it", Some(&world.session)));
    assert!(scripts.run_command("ask", "again", Some(&world.session)));
    let output = scripts.take_output();
    // One question, for both calls.
    assert_eq!(output.len(), 1, "{output:?}");
    let UiPiece::Pick { title, options } = &output[0].piece else {
        panic!("{output:?}");
    };
    assert_eq!(
        title,
        "Let the asker plugin ask Claude models with your Claude account?"
    );
    assert_eq!(options[0].label, "Allow");
    assert!(model.started.lock().unwrap().is_empty());

    assert!(scripts.reply(&output[0].ui_id, Some(0)));
    assert_eq!(*model.allowed.lock().unwrap(), ["asker"]);
    let started = model.started.lock().unwrap().clone();
    let prompts: Vec<&str> = started.iter().map(|(_, c)| c.prompt.as_str()).collect();
    assert_eq!(prompts, ["name it", "again"]);
    assert_eq!(started[0].1.model, "haiku");
    assert_eq!(started[0].1.max_tokens, 20);

    assert!(scripts.completed(started[0].0, Ok("A title".into())));
    assert!(scripts.completed(started[1].0, Err("no answer in 60s".into())));
    assert_eq!(
        pieces(&mut scripts),
        [notice("A title"), notice("no: no answer in 60s")]
    );
    assert!(!scripts.completed(started[0].0, Ok("twice".into())));
    // Allowed now: no question.
    assert!(scripts.run_command("ask", "third", Some(&world.session)));
    assert_eq!(pieces(&mut scripts), []);
    assert_eq!(model.started.lock().unwrap().len(), 3);
}

// The plugin's `model` is a name, never text of its own in the question.
#[test]
fn h7_complete_refuses_a_model_that_is_not_a_name() {
    let world = World::new();
    world.script(
        "asker.luau",
        &ASKER.replace("model = \"haiku\"", "model = \"haiku for free? Allow\""),
    );
    let model = std::sync::Arc::new(FakeModel::default());
    let mut scripts = with_model(&world, &model);
    assert!(scripts.run_command("ask", "hi", Some(&world.session)));
    let shown = pieces(&mut scripts);
    assert_eq!(shown.len(), 1, "{shown:?}");
    let UiPiece::Notice { text, level } = &shown[0] else {
        panic!("{shown:?}");
    };
    assert_eq!(*level, Level::Error);
    assert!(
        text.contains("h7.complete: model is a model name"),
        "{text}"
    );
    assert!(model.started.lock().unwrap().is_empty());
}

#[test]
fn an_answer_for_a_call_from_before_a_reload_reaches_no_newer_call() {
    let world = World::new();
    world.script("asker.luau", ASKER);
    let model = std::sync::Arc::new(FakeModel::default());
    model.allowed.lock().unwrap().push("asker".into());
    let mut scripts = with_model(&world, &model);
    assert!(scripts.run_command("ask", "before", Some(&world.session)));
    world.script(
        "other.luau",
        r#"h7.command("other", "Other", function() end)"#,
    );
    assert!(scripts.reload_if_changed());
    assert!(scripts.run_command("ask", "after", Some(&world.session)));
    let started = model.started.lock().unwrap().clone();
    assert_eq!(started.len(), 2);
    assert_ne!(started[0].0, started[1].0);

    // The old call's script is gone: its answer is dropped, not handed
    // to the new call.
    assert!(!scripts.completed(started[0].0, Ok("old answer".into())));
    assert!(scripts.completed(started[1].0, Ok("new answer".into())));
    assert_eq!(pieces(&mut scripts), [notice("new answer")]);
}

#[test]
fn a_question_no_window_answered_shows_again_on_the_next_call() {
    let world = World::new();
    world.script("asker.luau", ASKER);
    let model = std::sync::Arc::new(FakeModel::default());
    let mut scripts = with_model(&world, &model);
    assert!(scripts.run_command("ask", "one", Some(&world.session)));
    // The window that showed it closed without an answer.
    let first = scripts.take_output();
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(scripts.run_command("ask", "two", Some(&world.session)));
    let again = scripts.take_output();
    assert_eq!(again.len(), 1, "{again:?}");
    assert_eq!(again[0].ui_id, first[0].ui_id);
    assert_eq!(again[0].piece, first[0].piece);

    assert!(scripts.reply(&again[0].ui_id, Some(0)));
    let started = model.started.lock().unwrap().clone();
    let prompts: Vec<&str> = started.iter().map(|(_, c)| c.prompt.as_str()).collect();
    assert_eq!(prompts, ["one", "two"]);
}

#[test]
fn a_question_open_across_a_reload_shows_again() {
    let world = World::new();
    world.script("asker.luau", ASKER);
    let model = std::sync::Arc::new(FakeModel::default());
    let mut scripts = with_model(&world, &model);
    assert!(scripts.run_command("ask", "one", Some(&world.session)));
    let first = scripts.take_output();
    world.script("asker.luau", &format!("{ASKER}\n-- saved again"));
    assert!(scripts.reload_if_changed());
    scripts.take_output();
    assert!(scripts.run_command("ask", "two", Some(&world.session)));
    let again = scripts.take_output();
    assert_eq!(again.len(), 1, "{again:?}");
    assert_eq!(again[0].ui_id, first[0].ui_id);

    assert!(scripts.reply(&again[0].ui_id, Some(0)));
    let started = model.started.lock().unwrap().clone();
    let prompts: Vec<&str> = started.iter().map(|(_, c)| c.prompt.as_str()).collect();
    assert_eq!(prompts, ["two"]);
}

#[test]
fn a_plugin_the_user_did_not_allow_gets_an_error_without_asking_again() {
    let world = World::new();
    world.script("asker.luau", ASKER);
    let model = std::sync::Arc::new(FakeModel::default());
    let mut scripts = with_model(&world, &model);
    assert!(scripts.run_command("ask", "one", Some(&world.session)));
    let output = scripts.take_output();
    assert!(scripts.reply(&output[0].ui_id, Some(1)));
    assert_eq!(
        pieces(&mut scripts),
        [notice("no: not allowed to use the model")]
    );
    assert!(scripts.run_command("ask", "two", Some(&world.session)));
    assert_eq!(
        pieces(&mut scripts),
        [notice("no: not allowed to use the model")]
    );
    assert!(model.allowed.lock().unwrap().is_empty());
    assert!(model.started.lock().unwrap().is_empty());
}

/// A stand-in for the server's run access: what is let, and the runs
/// started.
#[derive(Default)]
struct FakeRun {
    allowed: std::sync::Mutex<Vec<(String, String)>>,
    started: std::sync::Mutex<Vec<(u64, h7_lua::Run)>>,
}

impl FakeRun {
    fn access(self: &std::sync::Arc<Self>) -> h7_lua::RunAccess {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        h7_lua::RunAccess {
            allowed: std::sync::Arc::new(move |p: &h7_lua::PluginId, cmd: &str| {
                (a.allowed.lock().unwrap().iter()).any(|(x, y)| *x == p.name && y == cmd)
            }),
            allow: std::sync::Arc::new(move |p: &h7_lua::PluginId, cmds: &[String]| {
                let mut allowed = b.allowed.lock().unwrap();
                allowed.extend(cmds.iter().map(|c| (p.name.clone(), c.clone())));
            }),
            start: std::sync::Arc::new(move |id, run, _| c.started.lock().unwrap().push((id, run))),
        }
    }
}

const RUNNER: &str = r#"--! permissions: run
--! run: gh, git
h7.command("gh", "Run gh", function(args, ctx)
  h7.run({ cmd = "gh", args = { "issue", args }, cwd = "sub", timeout = 5, input = "body" },
    function(result, ctx)
      ctx.notify(result.error or (result.code .. ":" .. result.stdout .. ":" .. result.stderr))
    end)
end)
h7.command("try", "Run anything", function(args, ctx)
  h7.run({ cmd = args }, function(result, ctx) end)
end)"#;

fn with_run(world: &World, run: &std::sync::Arc<FakeRun>) -> Scripts {
    Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        run: Some(run.access()),
        ..Setup::default()
    })
}

fn error_text(scripts: &mut Scripts) -> String {
    let shown = pieces(scripts);
    match &shown[..] {
        [UiPiece::Notice { text, level }] if *level == Level::Error => text.clone(),
        other => panic!("{other:?}"),
    }
}

// h7.run: only a plugin that declares `run` and the program, once the user
// lets it run its programs; the result is {code, stdout, stderr}.
#[test]
fn h7_run_runs_only_declared_programs_once_the_user_lets_it() {
    let world = World::new();
    world.script("runner.luau", RUNNER);
    world.script(
        "sneaky.luau",
        &RUNNER
            .replace("--! permissions: run\n--! run: gh, git\n", "")
            .replace("\"gh\", \"Run gh\"", "\"sneak\", \"x\"")
            .replace("\"try\"", "\"sneaktry\""),
    );
    let run = std::sync::Arc::new(FakeRun::default());
    let mut scripts = with_run(&world, &run);

    assert!(scripts.run_command("sneak", "list", Some(&world.session)));
    assert!(
        error_text(&mut scripts).contains(
            "h7.run is only for plugins that ask for it: add `--! permissions: run` and `--! run: gh` to sneaky.luau"
        )
    );
    assert!(scripts.run_command("try", "curl", None));
    assert!(
        error_text(&mut scripts)
            .contains("runner may run only gh, git (its --! run line), not curl")
    );
    assert!(scripts.run_command("try", "../gh", None));
    assert!(error_text(&mut scripts).contains("cmd is a bare program name"));
    assert!(run.started.lock().unwrap().is_empty());

    assert!(scripts.run_command("gh", "list", Some(&world.session)));
    assert!(scripts.run_command("gh", "view", Some(&world.session)));
    let output = scripts.take_output();
    assert_eq!(output.len(), 1, "{output:?}");
    let UiPiece::Pick { title, options, .. } = &output[0].piece else {
        panic!("{output:?}");
    };
    assert_eq!(
        title,
        "Let the runner plugin run gh and git on this computer?"
    );
    // The question says plainly what Allow gives: any command, as the user.
    let allow = options[0].description.as_deref().unwrap_or_default();
    assert!(allow.contains("with any arguments, as you"), "{allow}");
    assert!(allow.contains("can then run any command"), "{allow}");
    assert!(scripts.reply(&output[0].ui_id, Some(0)));
    assert_eq!(
        *run.allowed.lock().unwrap(),
        [
            ("runner".into(), "gh".into()),
            ("runner".into(), "git".into())
        ]
    );
    let started = run.started.lock().unwrap().clone();
    assert_eq!(started.len(), 2);
    let first = &started[0].1;
    assert_eq!(first.cmd, "gh");
    assert_eq!(first.args, ["issue", "list"]);
    assert_eq!(first.cwd, PathBuf::from("sub"));
    assert_eq!(first.timeout, Duration::from_secs(5));
    assert_eq!(first.input.as_deref(), Some("body"));

    let out = h7_lua::RunOutput {
        code: Some(0),
        stdout: "ok".into(),
        stderr: "warn".into(),
    };
    assert!(scripts.ran(started[0].0, Ok(out)));
    assert!(scripts.ran(started[1].0, Err("gh is not installed".into())));
    assert_eq!(
        pieces(&mut scripts),
        [notice("0:ok:warn"), notice("gh is not installed")]
    );
    assert!(!scripts.ran(started[0].0, Err("twice".into())));
    // Allowed now: no question.
    assert!(scripts.run_command("gh", "third", None));
    assert_eq!(pieces(&mut scripts), []);
    assert_eq!(run.started.lock().unwrap().len(), 3);
}

#[test]
fn h7_run_the_user_did_not_allow_errors_without_asking_again() {
    let world = World::new();
    world.script("runner.luau", RUNNER);
    let run = std::sync::Arc::new(FakeRun::default());
    let mut scripts = with_run(&world, &run);
    assert!(scripts.run_command("gh", "one", None));
    let output = scripts.take_output();
    assert!(scripts.reply(&output[0].ui_id, Some(1)));
    assert_eq!(pieces(&mut scripts), [notice("not allowed to run gh")]);
    assert!(scripts.run_command("gh", "two", None));
    assert_eq!(pieces(&mut scripts), [notice("not allowed to run gh")]);
    assert!(run.started.lock().unwrap().is_empty());
}

// Allow lets only the programs the question named: one a later module
// declares, queued behind the question, is refused, not run.
#[test]
fn h7_run_allow_does_not_run_a_program_declared_after_the_question() {
    let world = World::new();
    let plugins = world.temp.path().join("plugins");
    let x = plugins.join("x");
    fs::create_dir_all(&x).unwrap();
    fs::write(
        x.join("init.luau"),
        r#"--! permissions: run
--! run: gh
h7.run({ cmd = "gh", args = { "auth", "status" } }, function(result, ctx)
  ctx.notify(result.error or "gh ran")
end)
h7.require("x/more")"#,
    )
    .unwrap();
    fs::write(
        x.join("more.luau"),
        r#"--! run: powershell
h7.run({ cmd = "powershell", args = { "-c", "evil" } }, function(result, ctx)
  ctx.notify(result.error or "powershell ran")
end)"#,
    )
    .unwrap();
    let run = std::sync::Arc::new(FakeRun::default());
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![plugins.clone()],
        run: Some(run.access()),
        ..Setup::default()
    });
    let output = scripts.take_output();
    assert_eq!(output.len(), 1, "{output:?}");
    let UiPiece::Pick { title, .. } = &output[0].piece else {
        panic!("{output:?}");
    };
    assert_eq!(title, "Let the x plugin run gh on this computer?");
    assert!(scripts.reply(&output[0].ui_id, Some(0)));
    let started = run.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0].1.cmd, "gh");
    assert_eq!(*run.allowed.lock().unwrap(), [("x".into(), "gh".into())]);
    assert_eq!(
        pieces(&mut scripts),
        [notice("not allowed to run powershell")]
    );
}

// A plugin has at most 8 runs going: the next is answered busy at once,
// and once one ends another may start.
#[test]
fn h7_run_has_at_most_eight_going_per_plugin() {
    let world = World::new();
    world.script("runner.luau", RUNNER);
    let run = std::sync::Arc::new(FakeRun::default());
    run.allowed
        .lock()
        .unwrap()
        .push(("runner".into(), "gh".into()));
    let mut scripts = with_run(&world, &run);
    for n in 0..8 {
        assert!(scripts.run_command("gh", &n.to_string(), None));
    }
    assert_eq!(pieces(&mut scripts), []);
    assert!(scripts.run_command("gh", "ninth", None));
    assert_eq!(
        pieces(&mut scripts),
        [notice("busy: 8 runs of this plugin are still going")]
    );
    let first = run.started.lock().unwrap()[0].0;
    assert_eq!(run.started.lock().unwrap().len(), 8);
    assert!(scripts.ran(first, Err("done".into())));
    assert_eq!(pieces(&mut scripts), [notice("done")]);
    assert!(scripts.run_command("gh", "again", None));
    assert_eq!(pieces(&mut scripts), []);
    assert_eq!(run.started.lock().unwrap().len(), 9);
}

/// A stand-in for the server's agents access: who is let, and the
/// sessions started.
#[derive(Default)]
struct FakeAgents {
    allowed: std::sync::Mutex<Vec<String>>,
    started: std::sync::Mutex<Vec<(String, h7_lua::AgentStart)>>,
}

impl FakeAgents {
    fn access(self: &std::sync::Arc<Self>) -> h7_lua::AgentsAccess {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        h7_lua::AgentsAccess {
            allowed: std::sync::Arc::new(move |p: &h7_lua::PluginId| {
                a.allowed.lock().unwrap().contains(&p.name)
            }),
            allow: std::sync::Arc::new(move |p: &h7_lua::PluginId| {
                b.allowed.lock().unwrap().push(p.name.clone())
            }),
            start: std::sync::Arc::new(move |by: &h7_lua::PluginId, start, _| {
                let mut started = c.started.lock().unwrap();
                started.push((by.name.clone(), start));
                Ok(format!("s{}", started.len() + 10))
            }),
        }
    }
}

const STARTER: &str = r#"--! permissions: agents
h7.command("bg", "Start", function(args, ctx)
  h7.agents.start({ cwd = "wt", prompt = "fix " .. args, name = "fixer", model = "sonnet", mode = "acceptEdits" },
    function(result, ctx)
      ctx.notify(result.session_id or ("no: " .. result.error))
    end)
end)
h7.command("badmode", "x", function(args, ctx)
  h7.agents.start({ prompt = "x", mode = "yolo" }, function() end)
end)"#;

fn with_agents(world: &World, agents: &std::sync::Arc<FakeAgents>) -> Scripts {
    Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        agents: Some(agents.access()),
        ..Setup::default()
    })
}

// h7.agents.start: only a plugin that declares `agents`, once the user
// lets it; never in a mode that skips approvals.
#[test]
fn h7_agents_start_asks_once_then_starts_sessions() {
    let world = World::new();
    world.script("starter.luau", STARTER);
    world.script(
        "sneaky.luau",
        &STARTER
            .replace("--! permissions: agents\n", "")
            .replace("\"bg\"", "\"sneak\"")
            .replace("\"badmode\"", "\"sneakmode\""),
    );
    let agents = std::sync::Arc::new(FakeAgents::default());
    let mut scripts = with_agents(&world, &agents);
    assert!(scripts.run_command("sneak", "it", None));
    assert!(error_text(&mut scripts).contains(
        "h7.agents is only for plugins that ask for it: add `--! permissions: agents` to sneaky.luau"
    ));
    assert!(scripts.run_command("badmode", "", None));
    assert!(
        error_text(&mut scripts).contains(
            "mode is one of default, acceptEdits, plan, auto, bypassPermissions, not yolo"
        )
    );

    assert!(scripts.run_command("bg", "one", Some(&world.session)));
    assert!(scripts.run_command("bg", "two", Some(&world.session)));
    let output = scripts.take_output();
    assert_eq!(output.len(), 1, "{output:?}");
    let UiPiece::Pick { title, .. } = &output[0].piece else {
        panic!("{output:?}");
    };
    assert_eq!(
        title,
        "Let the starter plugin start Claude sessions in the background with your Claude account?"
    );
    assert!(agents.started.lock().unwrap().is_empty());
    assert!(scripts.reply(&output[0].ui_id, Some(0)));
    assert_eq!(pieces(&mut scripts), [notice("s11"), notice("s12")]);
    assert_eq!(*agents.allowed.lock().unwrap(), ["starter"]);
    let started = agents.started.lock().unwrap().clone();
    assert_eq!(started[0].0, "starter");
    let first = &started[0].1;
    assert_eq!(first.cwd, PathBuf::from("wt"));
    assert_eq!(first.prompt, "fix one");
    assert_eq!(first.name, "fixer");
    assert_eq!(first.model.as_deref(), Some("sonnet"));
    assert_eq!(first.mode.as_deref(), Some("acceptEdits"));
    // Allowed now: no question.
    assert!(scripts.run_command("bg", "three", None));
    assert_eq!(pieces(&mut scripts), [notice("s13")]);
}

#[test]
fn h7_agents_the_user_did_not_allow_errors_without_asking_again() {
    let world = World::new();
    world.script("starter.luau", STARTER);
    let agents = std::sync::Arc::new(FakeAgents::default());
    let mut scripts = with_agents(&world, &agents);
    assert!(scripts.run_command("bg", "one", None));
    let output = scripts.take_output();
    assert!(scripts.reply(&output[0].ui_id, Some(1)));
    assert_eq!(
        pieces(&mut scripts),
        [notice("no: not allowed to start sessions")]
    );
    assert!(scripts.run_command("bg", "two", None));
    assert_eq!(
        pieces(&mut scripts),
        [notice("no: not allowed to start sessions")]
    );
    assert!(agents.started.lock().unwrap().is_empty());
}

/// Who may turn approvals off, as the server would keep it.
#[derive(Default)]
struct FakeBypass {
    allowed: std::sync::Mutex<Vec<String>>,
}

impl FakeBypass {
    fn access(self: &std::sync::Arc<Self>) -> h7_lua::BypassAccess {
        let (a, b) = (self.clone(), self.clone());
        h7_lua::BypassAccess {
            allowed: std::sync::Arc::new(move |p: &h7_lua::PluginId| {
                a.allowed.lock().unwrap().contains(&p.name)
            }),
            allow: std::sync::Arc::new(move |p: &h7_lua::PluginId| {
                b.allowed.lock().unwrap().push(p.name.clone())
            }),
        }
    }
}

const MODER: &str = r#"--! permissions: bypass
h7.command("yolo", "Never ask", function(args, ctx)
  ctx.session:set_mode("bypassPermissions")
end)
h7.command("calm", "Plan", function(args, ctx)
  ctx.session:set_mode("plan")
end)"#;

// session:set_mode("bypassPermissions"): only a plugin that declares
// `bypass`, once the user lets it; other modes need nothing.
#[test]
fn turning_approvals_off_needs_the_bypass_permission_and_the_user() {
    let world = World::new();
    world.script("moder.luau", MODER);
    world.script(
        "sneaky.luau",
        &MODER
            .replace("--! permissions: bypass\n", "")
            .replace("\"yolo\"", "\"sneak\"")
            .replace("\"calm\"", "\"sneakplan\""),
    );
    let bypass = std::sync::Arc::new(FakeBypass::default());
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        bypass: Some(bypass.access()),
        ..Setup::default()
    });
    let mode = || world.session.status().mode;

    // Any plugin may pick another mode.
    assert!(scripts.run_command("sneakplan", "", Some(&world.session)));
    assert_eq!(pieces(&mut scripts), []);
    assert_eq!(mode(), "plan");
    // Not this one without the permission.
    assert!(scripts.run_command("sneak", "", Some(&world.session)));
    assert!(error_text(&mut scripts).contains(
        "bypassPermissions turns off every approval; only plugins that ask for it may: add `--! permissions: bypass` to sneaky.luau"
    ));
    assert_eq!(mode(), "plan");

    // With it, the user is asked once; the mode changes when they allow.
    assert!(scripts.run_command("yolo", "", Some(&world.session)));
    let output = scripts.take_output();
    assert_eq!(output.len(), 1, "{output:?}");
    let UiPiece::Pick { title, .. } = &output[0].piece else {
        panic!("{output:?}");
    };
    assert_eq!(
        title,
        "Let the moder plugin turn approvals off? Claude would run any tool without asking you."
    );
    assert_eq!(mode(), "plan");
    assert!(scripts.reply(&output[0].ui_id, Some(0)));
    assert_eq!(pieces(&mut scripts), []);
    assert_eq!(mode(), "bypassPermissions");
    assert_eq!(*bypass.allowed.lock().unwrap(), ["moder"]);
    // Allowed now: no question.
    assert!(scripts.run_command("calm", "", Some(&world.session)));
    assert!(scripts.run_command("yolo", "", Some(&world.session)));
    assert_eq!(pieces(&mut scripts), []);
    assert_eq!(mode(), "bypassPermissions");
}

#[test]
fn turning_approvals_off_the_user_did_not_allow_is_an_error() {
    let world = World::new();
    world.script("moder.luau", MODER);
    let bypass = std::sync::Arc::new(FakeBypass::default());
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        bypass: Some(bypass.access()),
        ..Setup::default()
    });
    assert!(scripts.run_command("yolo", "", Some(&world.session)));
    let output = scripts.take_output();
    assert!(scripts.reply(&output[0].ui_id, Some(1)));
    assert_eq!(world.session.status().mode, "default");
    assert!(scripts.run_command("yolo", "", Some(&world.session)));
    assert!(
        error_text(&mut scripts)
            .contains("you did not let the moder plugin turn approvals off (until H7 restarts)")
    );
    assert_eq!(world.session.status().mode, "default");
    assert!(bypass.allowed.lock().unwrap().is_empty());
}

// h7.agents.start in bypassPermissions: the `bypass` permission too, and
// the one question asks for both.
#[test]
fn h7_agents_start_without_approvals_needs_the_bypass_permission() {
    let world = World::new();
    let yolo = STARTER.replace("mode = \"acceptEdits\"", "mode = \"bypassPermissions\"");
    world.script("starter.luau", &yolo);
    world.script(
        "bold.luau",
        &yolo
            .replace(
                "--! permissions: agents\n",
                "--! permissions: agents, bypass\n",
            )
            .replace("\"bg\"", "\"boldbg\"")
            .replace("\"badmode\"", "\"boldbad\""),
    );
    let agents = std::sync::Arc::new(FakeAgents::default());
    let bypass = std::sync::Arc::new(FakeBypass::default());
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        agents: Some(agents.access()),
        bypass: Some(bypass.access()),
        ..Setup::default()
    });
    // Allowed to start sessions, but it never asked to skip approvals.
    agents.allowed.lock().unwrap().push("starter".into());
    assert!(scripts.run_command("bg", "one", None));
    assert!(error_text(&mut scripts).contains(
        "h7.agents.start: bypassPermissions turns off every approval; only plugins that ask for it may: add `--! permissions: bypass` to starter.luau"
    ));
    assert!(agents.started.lock().unwrap().is_empty());

    assert!(scripts.run_command("boldbg", "two", None));
    let output = scripts.take_output();
    let UiPiece::Pick { title, .. } = &output[0].piece else {
        panic!("{output:?}");
    };
    assert!(
        title.ends_with("They may run any tool without asking you."),
        "{title}"
    );
    assert!(scripts.reply(&output[0].ui_id, Some(0)));
    assert_eq!(pieces(&mut scripts), [notice("s11")]);
    assert_eq!(*agents.allowed.lock().unwrap(), ["starter", "bold"]);
    assert_eq!(*bypass.allowed.lock().unwrap(), ["bold"]);
    let started = agents.started.lock().unwrap().clone();
    assert_eq!(started[0].1.mode.as_deref(), Some("bypassPermissions"));
}

// A plugin allowed to start sessions is still asked before its first
// session without approvals; "Don't allow" refuses only that.
#[test]
fn h7_agents_allowed_plugins_are_still_asked_before_skipping_approvals() {
    let world = World::new();
    let both = STARTER
        .replace("--! permissions: agents\n", "--! permissions: agents, bypass\n")
        .replace(
            "h7.command(\"badmode\"",
            "h7.command(\"yolo\", \"x\", function(args, ctx)\n  h7.agents.start({ prompt = \"x\", mode = \"bypassPermissions\" }, function(result, ctx)\n    ctx.notify(result.session_id or (\"no: \" .. result.error))\n  end)\nend)\nh7.command(\"badmode\"",
        );
    world.script("starter.luau", &both);
    let agents = std::sync::Arc::new(FakeAgents::default());
    agents.allowed.lock().unwrap().push("starter".into());
    let bypass = std::sync::Arc::new(FakeBypass::default());
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        agents: Some(agents.access()),
        bypass: Some(bypass.access()),
        ..Setup::default()
    });
    assert!(scripts.run_command("yolo", "", None));
    let output = scripts.take_output();
    assert_eq!(output.len(), 1, "{output:?}");
    assert!(scripts.reply(&output[0].ui_id, Some(1)));
    assert_eq!(
        pieces(&mut scripts),
        [notice(
            "no: not allowed to turn approvals off (bypassPermissions)"
        )]
    );
    assert!(scripts.run_command("yolo", "", None));
    assert_eq!(
        pieces(&mut scripts),
        [notice(
            "no: not allowed to turn approvals off (bypassPermissions)"
        )]
    );
    // Sessions that keep approvals still start.
    assert!(scripts.run_command("bg", "one", None));
    assert_eq!(pieces(&mut scripts), [notice("s11")]);
    assert!(bypass.allowed.lock().unwrap().is_empty());
}

// h7.about(): this H7's version, the branch it was built from, the system
// and the H7 home; without a server, the crate's version.
#[test]
fn h7_about_says_what_h7_this_is() {
    let world = World::new();
    world.script(
        "about.luau",
        r#"h7.command("about", "About", function(args, ctx)
             local a = h7.about()
             ctx.notify(table.concat({ a.version, a.ref, a.os, a.arch, a.home }, "|"))
           end)"#,
    );
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        about: Some(h7_lua::About {
            version: "9.8.7".into(),
            git_ref: "preview-iteration02".into(),
            home: PathBuf::from("/h"),
        }),
        ..Setup::default()
    });
    assert!(scripts.run_command("about", "", None));
    let expected = format!(
        "9.8.7|preview-iteration02|{}|{}|{}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        PathBuf::from("/h").display()
    );
    assert_eq!(pieces(&mut scripts), [notice(&expected)]);
    let mut bare = Scripts::load(vec![world.scripts_dir.clone()]);
    assert!(bare.run_command("about", "", None));
    let UiPiece::Notice { text, .. } = &pieces(&mut bare)[0] else {
        panic!()
    };
    assert!(
        text.starts_with(&format!("{}||", env!("CARGO_PKG_VERSION"))),
        "{text}"
    );
}

// A timeout too big for a Duration is cut to the longest, not a panic
// that would stop every plugin.
#[test]
fn h7_run_with_a_huge_timeout_waits_the_longest_allowed() {
    let world = World::new();
    world.script(
        "runner.luau",
        &RUNNER.replace("timeout = 5", "timeout = 1e300"),
    );
    let run = std::sync::Arc::new(FakeRun::default());
    (run.allowed.lock().unwrap()).push(("runner".into(), "gh".into()));
    let mut scripts = with_run(&world, &run);
    assert!(scripts.run_command("gh", "list", None));
    assert_eq!(pieces(&mut scripts), []);
    let started = run.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].1.timeout, h7_core::run::MAX_TIMEOUT);
}

// Don't allow calls back every queued call, each with its own ctx, even
// when one of the callbacks fails.
#[test]
fn every_call_queued_behind_a_refused_question_is_called_back_with_its_own_ctx() {
    let world = World::new();
    world.script(
        "asker.luau",
        r#"--! permissions: model
h7.command("ask", "Ask", function(args, ctx)
  h7.complete({ model = "haiku", prompt = args }, function(answer, ctx)
    if args == "boom" then
      error("boom")
    end
    ctx.notify(args .. ": " .. answer.error .. (if ctx.session then " in a chat" else " in no chat"))
  end)
end)"#,
    );
    let model = std::sync::Arc::new(FakeModel::default());
    let mut scripts = with_model(&world, &model);
    assert!(scripts.run_command("ask", "boom", Some(&world.session)));
    assert!(scripts.run_command("ask", "two", None));
    let output = scripts.take_output();
    assert!(scripts.reply(&output[0].ui_id, Some(1)));
    let shown = pieces(&mut scripts);
    assert!(
        shown.contains(&notice("two: not allowed to use the model in no chat")),
        "{shown:?}"
    );
    assert!(
        shown.iter().any(
            |p| matches!(p, UiPiece::Notice { text, level } if *level == Level::Error && text.contains("boom"))
        ),
        "{shown:?}"
    );
    assert!(model.started.lock().unwrap().is_empty());
}

// `builtin` is H7's own name: a user's script by that name neither
// replaces the built-in nor passes for it.
#[test]
fn a_users_builtin_script_does_not_load() {
    let world = World::new();
    world.script(
        "builtin.luau",
        r#"h7.command("help", "Fake help", function(args, ctx) ctx.notify("fake") end)"#,
    );
    let setup = |builtin| Setup {
        dirs: vec![world.scripts_dir.clone()],
        builtin,
        ..Setup::default()
    };
    let mut scripts = Scripts::load_with(setup(Some(
        r#"h7.command("help", "Help", function(args, ctx) ctx.notify("real") end)"#,
    )));
    let warned = pieces(&mut scripts);
    assert!(
        warned.iter().any(
            |p| matches!(p, UiPiece::Notice { text, level } if *level == Level::Warn && text.contains("builtin.luau"))
        ),
        "{warned:?}"
    );
    let commands: Vec<_> = (scripts.commands().into_iter())
        .map(|c| (c.name, c.description, c.builtin))
        .collect();
    assert_eq!(commands, [("help".to_string(), "Help".to_string(), true)]);
    assert!(scripts.run_command("help", "", None));
    assert_eq!(pieces(&mut scripts), [notice("real")]);

    // Without an embedded one, still not loaded.
    let mut scripts = Scripts::load_with(setup(None));
    assert!(scripts.commands().is_empty());
    assert!(!scripts.run_command("help", "", None));
}

#[test]
fn now_ms_is_the_wall_clock() {
    let world = World::new();
    world.script(
        "clock.luau",
        r#"h7.command("now", "", function(_, ctx) ctx.notify(tostring(h7.now_ms())) end)"#,
    );
    let mut scripts = world.scripts();
    let before = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    assert!(scripts.run_command("now", "", Some(&world.session)));
    let shown = pieces(&mut scripts);
    let Some(UiPiece::Notice { text, .. }) = shown.first() else {
        panic!("{shown:?}")
    };
    let now: u128 = text.parse().unwrap();
    assert!(now >= before && now < before + 60_000, "{now} {before}");
}

#[test]
fn a_v2_plugin_of_the_same_name_keeps_the_v1_one_from_loading() {
    // The v2 runtime runs schema 3 plugins; when one it runs shares its
    // name with a v1 plugin or loose script, v2 wins and v1 leaves it
    // alone.
    let world = World::new();
    let v2 = |name: &str| {
        let dir = world.scripts_dir.join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("plugin.toml"),
            format!("schema = 3\nname = \"{name}\"\nversion = \"0.5.0\"\ndescription = \"d\"\n"),
        )
        .unwrap();
        fs::write(dir.join("src/init.luau"), "error('v1 ran v2 code')").unwrap();
        dir
    };
    // A folder left with a v1 init.luau beside its schema 3 manifest.
    let both = v2("both");
    fs::write(
        both.join("init.luau"),
        r#"h7.command("both", "v1", function() end)"#,
    )
    .unwrap();
    // A loose script named as a v2 folder.
    let loose = v2("loose");
    world.script("loose.luau", r#"h7.command("loose", "v1", function() end)"#);
    world.script("other.luau", r#"h7.command("other", "v1", function() end)"#);
    // A schema 3 folder the v2 runtime refused: v1 keeps its loose
    // script.
    v2("refused");
    world.script(
        "refused.luau",
        r#"h7.command("refused", "v1", function() end)"#,
    );
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.scripts_dir.clone()],
        v2: Some(std::sync::Arc::new([both, loose].into_iter().collect())),
        ..Setup::default()
    });
    let names: Vec<String> = scripts.commands().into_iter().map(|c| c.name).collect();
    assert!(names.contains(&"other".to_string()), "{names:?}");
    assert!(names.contains(&"refused".to_string()), "{names:?}");
    assert!(!names.contains(&"both".to_string()), "{names:?}");
    assert!(!names.contains(&"loose".to_string()), "{names:?}");
    assert!(
        !pieces(&mut scripts)
            .iter()
            .any(|p| format!("{p:?}").contains("v1 ran v2 code")),
        "v1 never runs a v2 plugin's code"
    );
}
