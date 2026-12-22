//! H7's default plugins (`plugin-registry/<name>/init.luau`), loaded from
//! their files.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_backend::fake::FakeBackend;
use h7_backend::{Catalog, ModelInfo};
use h7_core::{Approval, Core, Event as CoreEvent, Open, Session, Update};
use h7_lua::{Scripts, SessionInfo, Setup, Size, UiPiece};
use h7_protocol::{Anim, AnimKind, Event, GoalState, Span, Style, Transition, TransitionKind};

const NAMES: &[&str] = &[
    "motion.luau",
    "themes.luau",
    "status.luau",
    "agents.luau",
    "thinking.luau",
    "git.luau",
    "chats.luau",
    "models.luau",
    "working.luau",
    "saver.luau",
    "autotitle.luau",
];

fn bundled() -> Vec<(&'static str, &'static str)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry");
    NAMES
        .iter()
        .map(|name| {
            let plugin = name.trim_end_matches(".luau");
            let code = fs::read_to_string(dir.join(plugin).join("init.luau")).unwrap();
            (*name, &*Box::leak(code.into_boxed_str()))
        })
        .collect()
}

/// The manifests of the bundled plugins that have one, read as the
/// registry checker reads them: one that does not parse fails the test.
fn manifests() -> Vec<(String, h7_manifest::Manifest)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry");
    NAMES
        .iter()
        .map(|name| name.trim_end_matches(".luau"))
        .filter(|plugin| dir.join(plugin).join("plugin.toml").is_file())
        .map(|plugin| {
            let manifest = h7_manifest::parse_dir(&dir.join(plugin))
                .unwrap_or_else(|problems| panic!("{plugin}/plugin.toml: {problems:?}"));
            (plugin.to_string(), manifest)
        })
        .collect()
}

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let dir = exe
        .ancestors()
        .find(|d| {
            d.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        })
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    dir.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
}

struct World {
    _temp: tempfile::TempDir,
    core: Arc<Core>,
    chat: PathBuf,
}

impl World {
    fn new(config: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        fs::create_dir_all(&home).unwrap();
        let claude = fake_claude().display().to_string();
        fs::write(
            home.join("config.toml"),
            format!("claude = '{claude}'\n{config}"),
        )
        .unwrap();
        let chat = temp.path().join("chat");
        fs::create_dir_all(&chat).unwrap();
        let core = Core::new(home, temp.path().join("claude")).unwrap();
        World {
            _temp: temp,
            core: Arc::new(core),
            chat,
        }
    }

    fn scripts(&self) -> Scripts {
        let mut scripts = Scripts::load_with(Setup {
            bundled: bundled(),
            manifests: manifests(),
            core: Some(Arc::clone(&self.core)),
            sessions: Some(Arc::new(|| {
                let info = |busy, waiting| SessionInfo {
                    session_id: "s".into(),
                    chat_id: None,
                    cwd: "c".into(),
                    model: None,
                    mode: "default".into(),
                    busy,
                    waiting,
                    attached_clients: 1,
                    ..SessionInfo::default()
                };
                vec![info(true, false), info(false, true), info(false, false)]
            })),
            ..Setup::default()
        });
        // Loading shows nothing, not even an error.
        assert_eq!(scripts.take_output(), []);
        scripts
    }

    /// A session that ran `fixture` to the end of its turn, approving what
    /// it asked.
    fn session(&self, fixture: &str) -> Session {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../h7-claude/tests/fixtures")
            .join(fixture);
        self.session_of(&fs::read_to_string(path).unwrap())
    }

    /// A session that ran the stream-json `lines` to the end of its turn.
    fn session_of(&self, lines: &str) -> Session {
        fs::write(self.chat.join("fake-claude.jsonl"), lines).unwrap();
        let session = self.core.open(Open::New(self.chat.clone())).unwrap();
        let updates = session.listen();
        session.send("go").unwrap();
        loop {
            match updates.recv_timeout(Duration::from_secs(10)).unwrap() {
                Update::Event(CoreEvent::ApprovalNeeded { request_id, .. }) => {
                    session.approve(&request_id, Approval::Allow).unwrap();
                }
                Update::Event(CoreEvent::TurnEnded { .. }) => return session,
                _ => {}
            }
        }
    }
}

fn plain(line: &[Span]) -> String {
    line.iter().map(|s| s.text.as_str()).collect()
}

fn size() -> Size {
    Size {
        columns: 60,
        rows: 12,
    }
}

#[test]
fn the_theme_is_ember() {
    let scripts = World::new("").scripts();
    let lasting: Vec<UiPiece> = scripts.lasting().into_iter().map(|u| u.piece).collect();
    let UiPiece::Theme { name, colors } = &lasting[0] else {
        panic!("no theme: {lasting:?}");
    };
    assert_eq!(name, "ember");
    assert_eq!(colors["accent"], "#ff8f40");
    assert_eq!(colors["user_bg"], "#2a1d13");
    assert_eq!(colors["head_bg"], "#3a2214");
    // Tool lines are a step dimmer than the model's text.
    assert_eq!(colors["tool_text"], "#a8a29c");
    assert!(matches!(lasting[1], UiPiece::Motion { .. }));
    let UiPiece::Keys { bindings } = &lasting[2] else {
        panic!("no keys: {lasting:?}");
    };
    // In the plugins' load order, which is not this test's business.
    let mut keys: Vec<(&str, Option<u64>)> = bindings
        .iter()
        .map(|b| (b.key.as_str(), b.after_ms))
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [("ctrl+b", None), ("ctrl+t", None), ("idle", Some(300000))]
    );
}

/// The motion piece the bundled scripts keep for clients.
fn motion_piece(scripts: &Scripts) -> UiPiece {
    scripts
        .lasting()
        .into_iter()
        .map(|u| u.piece)
        .find(|p| matches!(p, UiPiece::Motion { .. }))
        .expect("a motion piece")
}

#[test]
fn motion_tells_the_tui_its_tokens_easings_and_presets() {
    let scripts = World::new("").scripts();
    let UiPiece::Motion {
        tokens,
        easings,
        presets,
        reduced,
        fps,
    } = motion_piece(&scripts)
    else {
        unreachable!()
    };
    assert_eq!(
        (tokens["fast"], tokens["normal"], tokens["slow"]),
        (120, 240, 480)
    );
    assert_eq!(easings["standard"], [0.4, 0.0, 0.2, 1.0]);
    assert_eq!(easings["linear"], [0.0, 0.0, 1.0, 1.0]);
    let spinner = &presets["spinner"];
    assert_eq!(spinner.kind, Some(AnimKind::Spin));
    assert_eq!(spinner.ms, Some(80));
    assert_eq!(spinner.frames.as_ref().unwrap()[0], "⠋");
    let sweep = &presets["ember_sweep"];
    assert_eq!(
        (sweep.kind, sweep.ms, sweep.delay_ms),
        (Some(AnimKind::Sweep), Some(2200), Some(3800))
    );
    for name in [
        "flicker",
        "pulse",
        "bead",
        "bead_idle",
        "fade_in",
        "fade_out",
        "tween",
    ] {
        assert!(presets.contains_key(name), "{name}");
    }
    assert!(!reduced);
    assert_eq!(fps, Some(60));
    // `motion.reduced = true` in config.toml.
    let scripts = World::new("[motion]\nreduced = true\n").scripts();
    assert!(matches!(
        motion_piece(&scripts),
        UiPiece::Motion { reduced: true, .. }
    ));
}

#[test]
fn plugins_require_motion_for_tokens_presets_and_easings() {
    let world = World::new("");
    let mut bundled = bundled();
    bundled.push((
        "probe.luau",
        r#"local motion = h7.require("motion")
           h7.command("probe", "", function(_, ctx)
             local a = motion.anim("pulse", {ms = "slow", ["loop"] = false})
             local s = motion.span("x", "agent", "spinner")
             local tr = motion.transition("dissolve", "generation")
             ctx.notify(table.concat({
               a.kind, a.ms, tostring(a["loop"]), a.to,
               s.anim.kind, s.anim.frames[2],
               tr.kind, tr.ms, tr.ease,
               motion.ease("linear", 0.25), motion.ease("standard", 0), motion.ease("standard", 1),
               string.format("%.2f", motion.ease("standard", 0.5)),
               tostring(motion.reduced),
             }, " "))
           end)"#,
    ));
    let mut scripts = Scripts::load_with(Setup {
        bundled,
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    assert_eq!(scripts.take_output(), []);
    assert!(scripts.run_command("probe", "", None));
    let UiPiece::Notice { text, .. } = &scripts.take_output()[0].piece else {
        panic!("no notice")
    };
    assert_eq!(
        text,
        "pulse 480 false gold spin ⠙ dissolve 330 standard 0.25 0 1 0.78 false"
    );
}

#[test]
fn the_screensaver_fills_the_window_and_moves() {
    let mut scripts = World::new("").scripts();
    assert!(scripts.key("idle", None, size()));
    let output = scripts.take_output();
    let UiPiece::Screen {
        key,
        lines,
        tick_ms,
        ..
    } = &output[0].piece
    else {
        panic!("no screen: {output:?}");
    };
    assert_eq!((key.as_str(), *tick_ms), ("saver", Some(330)));
    // The TUI dissolves each generation into the next, over a generation.
    let UiPiece::Screen { transition, .. } = &output[0].piece else {
        unreachable!()
    };
    assert_eq!(
        transition.as_ref(),
        Some(&Transition {
            kind: TransitionKind::Dissolve,
            ms: 330,
            ease: Some("linear".into()),
            first_only: None,
        })
    );
    assert_eq!(lines.len(), 12);
    for line in lines {
        let row = plain(line);
        assert_eq!(row.chars().count(), 60, "{row:?}");
        assert!(row.chars().all(|c| c == ' '
            || ('\u{2800}'..='\u{28ff}').contains(&c)
            || "h7·sessionrunigwatyk 0123456789".contains(c)));
    }
    let caption = "h7 · 3 sessions · 1 running · 1 waiting · any key";
    let middle = plain(&lines[6]);
    let at = middle.find(caption).expect("caption in the middle row");
    let before = middle[..at].chars().count();
    assert!(before.abs_diff(60 - before - caption.chars().count()) <= 1);
    assert!(middle[..at].ends_with("   "));
    let first = lines.clone();
    assert!(scripts.view_key("saver", "tick", None, size()));
    let UiPiece::Screen { lines, .. } = &scripts.take_output()[0].piece else {
        panic!("no next generation");
    };
    assert_ne!(*lines, first, "a generation changes the dots");
    assert!(scripts.view_key("saver", "x", None, size()));
    assert_eq!(
        scripts.take_output()[0].piece,
        UiPiece::Close {
            key: "saver".into()
        }
    );
}

// A big window costs no more than 120 by 40 characters of Life: the
// rest repeats them.
#[test]
fn the_screensaver_works_out_at_most_120_by_40_and_repeats_it() {
    let mut scripts = World::new("").scripts();
    let big = Size {
        columns: 400,
        rows: 120,
    };
    for at in [None, Some("tick")] {
        match at {
            None => assert!(scripts.key("idle", None, big)),
            Some(key) => assert!(scripts.view_key("saver", key, None, big)),
        }
        let output = scripts.take_output();
        let UiPiece::Screen { lines, .. } = &output[0].piece else {
            panic!("no screen: {output:?}");
        };
        assert_eq!(lines.len(), 120);
        let rows: Vec<Vec<char>> = lines.iter().map(|l| plain(l).chars().collect()).collect();
        assert!(rows.iter().all(|r| r.len() == 400));
        // Away from the caption (rows 59 to 61): down every 40, across
        // every 120.
        for r in (40..120).filter(|r| !(59..=61).contains(r)) {
            assert_eq!(rows[r], rows[r % 40], "row {r}");
        }
        for (r, row) in rows.iter().enumerate().take(40) {
            for (c, (a, b)) in row.iter().zip(&row[120..]).enumerate() {
                assert_eq!(a, b, "row {r} column {c}");
            }
        }
        assert!(rows.iter().flatten().any(|c| *c != ' '), "no dots");
    }
}

#[test]
fn thinking_is_labelled_with_its_first_words_unless_off() {
    let thinking = Event::Thinking {
        id: "t1".into(),
        text: "The user wants a --shout flag on greet. First find argv.".into(),
        duration_ms: Some(7000),
    };
    let mut scripts = World::new("").scripts();
    scripts.dispatch(&thinking, None);
    assert_eq!(
        scripts.take_output()[0].piece,
        UiPiece::Label {
            target: "t1".into(),
            text: "a --shout flag on greet".into(),
            style: Some(Style {
                anim: Some(Anim {
                    kind: Some(AnimKind::Fade),
                    ms: Some(240),
                    ease: Some("enter".into()),
                    ..Anim::default()
                }),
                ..Style::default()
            }),
        }
    );
    let redacted = Event::Thinking {
        id: "t2".into(),
        text: String::new(),
        duration_ms: Some(6000),
    };
    scripts.dispatch(&redacted, None);
    assert_eq!(scripts.take_output(), []);
    let world = World::new("[thinking]\nsummary = 'off'\n");
    let setting = world.core.setting("thinking.summary");
    let mut off = world.scripts();
    off.dispatch(&thinking, None);
    assert_eq!(off.take_output(), [], "{setting:?}");
}

#[test]
fn the_status_line_counts_tasks_and_agents_and_the_keys_open_their_views() {
    let world = World::new("");
    let session = world.session("subagents.jsonl");
    let mut scripts = world.scripts();
    scripts.dispatch(&Event::Todos { todos: vec![] }, Some(&session));
    let output = scripts.take_output();
    let UiPiece::Status {
        key, text, spans, ..
    } = &output[0].piece
    else {
        panic!("no status: {output:?}");
    };
    assert_eq!(key, "status.luau");
    assert!(text.contains("haiku 5.5"), "{text}");
    assert!(text.contains("0/2 tasks  ctrl+t"), "{text}");
    // Its one subagent finished before the status line saw it run: no
    // batch to report; the threads list keeps the history.
    assert!(!text.contains("│"), "{text}");
    assert!(spans.is_some());

    let fade_in = Some(Transition {
        kind: TransitionKind::Fade,
        ms: 120,
        ease: Some("standard".into()),
        first_only: Some(true),
    });
    let tall = Size {
        columns: 100,
        rows: 30,
    };
    assert!(scripts.key("ctrl+t", Some(&session), tall));
    let output = scripts.take_output();
    let UiPiece::List {
        key,
        placement,
        right,
        transition,
        ..
    } = &output[0].piece
    else {
        panic!("no plan: {output:?}");
    };
    assert_eq!(key, "plan");
    assert_eq!(*placement, Some(h7_protocol::Placement::Popup));
    assert_eq!(*transition, fade_in);
    assert_eq!(right.as_deref(), Some("0/2"));
    plan_rows_dump(&output);
}

/// A plan's rows as `id glyph name state`, one a line.
fn plan_rows_dump(output: &[h7_lua::Ui]) -> Vec<String> {
    let rows = output.iter().rev().find_map(|u| match &u.piece {
        UiPiece::List { key, rows, .. } if key == "plan" => Some(rows),
        _ => None,
    });
    let rows = rows.unwrap_or_else(|| panic!("no plan: {output:?}"));
    (rows.iter())
        .map(|row| {
            let text = |key: &str| match row.cells.get(key) {
                Some(h7_protocol::Cell::Spans(spans)) => plain(spans),
                _ => String::new(),
            };
            let glyph = row
                .glyph
                .as_ref()
                .map(|g| g.text.clone())
                .unwrap_or_default();
            let state = text("state");
            format!(
                "{} {}{glyph} {}{}",
                row.id,
                "  ".repeat(row.depth as usize),
                text("name"),
                if state.is_empty() {
                    String::new()
                } else {
                    format!(" · {state}")
                }
            )
        })
        .collect()
}

#[test]
fn the_plan_nests_each_agent_under_the_todo_it_took_and_enter_opens_it() {
    let world = World::new("");
    let session = world.session("subagents.jsonl");
    let mut scripts = world.threads(
        vec![(info("s", false, false, 1, 0), Some(session.clone()))],
        &[(1, "s")],
    );
    assert!(scripts.key_from(Some(1), "ctrl+t", Some(&session), size()));
    let output = scripts.take_output();
    assert_eq!(errors(&output), Vec::<String>::new());
    let rows = plan_rows_dump(&output);
    assert_eq!(
        rows,
        [
            "todo:1 ◆ Auditing the auth module",
            "a:toolu_task1   ✓ audit the auth module · done",
            "todo:2 ○ write the release notes",
        ]
    );
    let row = Some("a:toolu_task1".to_string());
    assert!(scripts.view_key_from(Some(1), "plan", "enter", Some(&session), size(), row));
    let pieces: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert_eq!(
        pieces,
        [
            UiPiece::Close { key: "plan".into() },
            UiPiece::Action {
                name: h7_protocol::Action::OpenAgent,
                arg: Some("toolu_task1".into()),
                session_id: None,
                back: Some("ctrl+t".into()),
            }
        ]
    );
}

#[test]
fn agents_with_no_todo_go_under_other_agents() {
    let world = World::new("");
    let session = world.session_of(&agents_turn(2, false));
    let mut scripts = world.threads(
        vec![(info("s", true, false, 1, 0), Some(session.clone()))],
        &[(1, "s")],
    );
    assert!(scripts.key_from(Some(1), "ctrl+t", Some(&session), size()));
    let output = scripts.take_output();
    assert_eq!(errors(&output), Vec::<String>::new());
    assert_eq!(
        plan_rows_dump(&output),
        [
            "others  other agents",
            "a:toolu_t1   ⠋ say hello in language 1",
            "a:toolu_t2   ⠋ say hello in language 2",
        ]
    );
}

#[test]
fn reduced_motion_holds_the_screensaver_still() {
    let mut scripts = World::new("[motion]\nreduced = true\n").scripts();
    assert!(scripts.key("idle", None, size()));
    let UiPiece::Screen { tick_ms, .. } = &scripts.take_output()[0].piece else {
        panic!("no screen");
    };
    assert_eq!(*tick_ms, None);
}

#[test]
fn without_motion_the_plugins_that_need_it_say_so_and_the_rest_load() {
    let world = World::new("");
    let mut scripts = Scripts::load_with(Setup {
        bundled: bundled(),
        manifests: manifests(),
        disabled: vec!["motion".into()],
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    let notices: Vec<String> = scripts
        .take_output()
        .into_iter()
        .filter_map(|u| match u.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    let why = "needs the motion plugin, which is turned off (plugins.disabled in config.toml)";
    // Schema-2 plugins are checked first, then the others as they load.
    let mut notices = notices;
    notices.sort();
    assert_eq!(
        notices,
        ["agents", "saver", "status", "thinking", "working"]
            .map(|n| format!("script {n}.luau: {why}"))
    );
    // The theme still loads.
    assert!(
        scripts
            .lasting()
            .iter()
            .any(|u| matches!(u.piece, UiPiece::Theme { .. }))
    );
}

/// The CLI's lines for a turn that starts `n` subagents; `finish` gives
/// each its result, otherwise they are still running when the turn ends.
fn agents_turn(n: usize, finish: bool) -> String {
    let id = "00000000-0000-0000-0000-0000000000c3";
    let mut lines = vec![serde_json::json!({
        "type": "system", "subtype": "init", "cwd": "/w", "session_id": id,
        "tools": ["Task"], "mcp_servers": [], "model": "claude-haiku-5-5",
        "permissionMode": "default", "slash_commands": []
    })];
    for i in 1..=n {
        lines.push(serde_json::json!({
            "type": "assistant", "parent_tool_use_id": null, "session_id": id,
            "message": {"model": "claude-haiku-5-5", "id": format!("msg_{i}"), "type": "message",
                "role": "assistant", "usage": {"input_tokens": 1, "output_tokens": 1},
                "content": [{"type": "tool_use", "id": format!("toolu_t{i}"), "name": "Task",
                    "input": {"description": format!("say hello in language {i}"),
                        "subagent_type": "general-purpose", "prompt": "Say hello."}}]}
        }));
    }
    if finish {
        for i in 1..=n {
            lines.push(serde_json::json!({
                "type": "user", "parent_tool_use_id": null, "session_id": id,
                "message": {"role": "user", "content": [{"tool_use_id": format!("toolu_t{i}"),
                    "type": "tool_result", "is_error": false,
                    "content": [{"type": "text", "text": "Hello."}]}]}
            }));
        }
    }
    lines.push(serde_json::json!({
        "type": "result", "subtype": "success", "is_error": false, "duration_ms": 900,
        "session_id": id, "total_cost_usd": 0.004, "usage": {"input_tokens": 9, "output_tokens": 70}
    }));
    lines.iter().map(|l| format!("{l}\n")).collect()
}

fn errors(pieces: &[h7_lua::Ui]) -> Vec<String> {
    pieces
        .iter()
        .filter_map(|u| match &u.piece {
            UiPiece::Notice {
                text,
                level: h7_protocol::Level::Error,
            } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

// The owner: ctrl+b showed `agents.luau:147: invalid argument #1 to
// 'match' (string expected, got userdata)`. A subagent that has not done
// anything yet has no `action`, and a missing field reached Lua as mlua's
// NULL userdata, which `or` does not replace.
#[test]
fn the_threads_list_and_tasks_open_for_a_subagent_that_has_done_nothing_yet() {
    let world = World::new("");
    let session = world.session_of(&agents_turn(1, false));
    let agents = session.agents();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].action, None);
    let mut scripts = world.threads(
        vec![(info("a", false, false, 1, 0), Some(session.clone()))],
        &[(1, "a")],
    );
    assert!(scripts.key_from(Some(1), "ctrl+b", Some(&session), size()));
    let output = scripts.take_output();
    assert_eq!(errors(&output), Vec::<String>::new());
    let rows = list_rows(&output);
    assert_eq!(rows[1].0, "a:a:toolu_t1");
    assert_eq!(rows[1].2, "say hello in language 1 · starting");
    assert!(scripts.key("ctrl+t", Some(&session), size()));
    assert_eq!(errors(&scripts.take_output()), Vec::<String>::new());
}

/// A thread's record as `h7.sessions()` gives it.
fn info(id: &str, busy: bool, waiting: bool, windows: u32, since: u64) -> SessionInfo {
    SessionInfo {
        session_id: id.into(),
        title: format!("thread {id}"),
        cwd: format!("/work/{id}-folder"),
        mode: "default".into(),
        busy,
        waiting,
        attached_clients: windows,
        since_ms: Some(since),
        ..SessionInfo::default()
    }
}

impl World {
    /// The default plugins over `threads` (a record, and the thread when
    /// it has one), with windows `(id, thread id)`.
    fn threads(
        &self,
        threads: Vec<(SessionInfo, Option<Session>)>,
        windows: &[(u64, &str)],
    ) -> Scripts {
        self.threads_in(Arc::new(std::sync::Mutex::new(threads)), windows)
            .0
    }

    /// [`World::threads`] over a list the test changes; the windows too,
    /// as (window, its thread's id).
    fn threads_in(&self, threads: Shared, windows: &[(u64, &str)]) -> (Scripts, Windows) {
        let (list, by_id, of) = (
            Arc::clone(&threads),
            Arc::clone(&threads),
            Arc::clone(&threads),
        );
        let windows: Vec<(u64, String)> =
            windows.iter().map(|(w, id)| (*w, id.to_string())).collect();
        let windows = Arc::new(std::sync::Mutex::new(windows));
        let open = Arc::clone(&windows);
        let mut scripts = Scripts::load_with(Setup {
            bundled: bundled(),
            manifests: manifests(),
            core: Some(Arc::clone(&self.core)),
            sessions: Some(Arc::new(move || {
                list.lock()
                    .unwrap()
                    .iter()
                    .map(|(i, _)| i.clone())
                    .collect()
            })),
            session_by_id: Some(Arc::new(move |id: &str| {
                let all = by_id.lock().unwrap();
                all.iter()
                    .find(|(i, _)| i.session_id == id)
                    .and_then(|(_, s)| s.clone())
            })),
            id_of: Some(Arc::new(move |session: &Session| {
                let all = of.lock().unwrap();
                (all.iter())
                    .find(|(_, s)| s.as_ref().is_some_and(|s| s.key() == session.key()))
                    .map(|(i, _)| i.session_id.clone())
            })),
            window: Some(Arc::new(move |window: u64| {
                let open = open.lock().unwrap();
                let (_, id) = open.iter().find(|(w, _)| *w == window)?;
                let all = threads.lock().unwrap();
                Some(
                    all.iter()
                        .find(|(i, _)| &i.session_id == id)
                        .and_then(|(_, s)| s.clone()),
                )
            })),
            ..Setup::default()
        });
        assert_eq!(scripts.take_output(), []);
        (scripts, windows)
    }
}

type Shared = Arc<std::sync::Mutex<Vec<(SessionInfo, Option<Session>)>>>;
type Windows = Arc<std::sync::Mutex<Vec<(u64, String)>>>;

/// The rows of the last list in `output`: id, its text cells joined,
/// whether dim, and its mark.
fn list_rows(output: &[h7_lua::Ui]) -> Vec<(String, String, String, bool, String)> {
    let piece = output.iter().rev().find_map(|u| match &u.piece {
        UiPiece::List { rows, .. } => Some(rows),
        _ => None,
    });
    let rows = piece.unwrap_or_else(|| panic!("no list: {output:?}"));
    (rows.iter())
        .map(|row| {
            let text = |key: &str| match row.cells.get(key) {
                Some(h7_protocol::Cell::Spans(spans)) => plain(spans),
                _ => String::new(),
            };
            let glyph = row
                .glyph
                .as_ref()
                .map(|g| g.text.clone())
                .unwrap_or_default();
            let mark = row
                .mark
                .as_ref()
                .map(|g| g.text.clone())
                .unwrap_or_default();
            (
                row.id.clone(),
                format!("{glyph} {}", text("name")),
                format!("{} · {}", text("name"), text("now")),
                row.dim,
                format!("{mark}|{}", text("where")),
            )
        })
        .collect()
}

fn list_selected(output: &[h7_lua::Ui]) -> Option<String> {
    output.iter().rev().find_map(|u| match &u.piece {
        UiPiece::List { selected, .. } => Some(selected.clone()),
        _ => None,
    })?
}

fn ids(rows: &[(String, String, String, bool, String)]) -> Vec<&str> {
    rows.iter().map(|r| r.0.as_str()).collect()
}

#[test]
fn the_threads_list_orders_here_then_need_you_then_by_activity_then_dormant() {
    let world = World::new("");
    let here = world.session_of(&agents_turn(0, true));
    let mut dormant = info("d1", false, false, 0, 50);
    dormant.dormant = true;
    let mut late_dormant = info("d2", false, false, 0, 500);
    late_dormant.dormant = true;
    let mut asking = info("n1", false, true, 0, 100);
    asking.asks = Some("Bash gh pr create --fill".into());
    let threads = vec![
        (dormant, None),
        (info("idle", false, false, 0, 400), None),
        (info("n2", false, true, 0, 200), None),
        (info("shown", false, true, 2, 300), None),
        (info("here", true, false, 2, 10), Some(here.clone())),
        (asking, None),
        (late_dormant, None),
    ];
    let mut scripts = world.threads(threads, &[(1, "here")]);
    assert!(scripts.key_from(Some(1), "ctrl+b", Some(&here), size()));
    let output = scripts.take_output();
    assert_eq!(errors(&output), Vec::<String>::new());
    let rows = list_rows(&output);
    assert_eq!(
        ids(&rows),
        [
            "t:here", "t:n1", "t:n2", "t:idle", "t:shown", "t:d2", "t:d1"
        ]
    );
    // Here: ▶, `here +1` (one other window too); at work with no tool yet.
    assert_eq!(rows[0].4, "▶|here +1");
    assert_eq!(rows[0].2, "thread here · thinking");
    // What it asks; a thread another window shows keeps its ◆ but is not
    // "need you"; where a thread no window shows is its folder.
    assert_eq!(rows[1].2, "thread n1 · asks: Bash gh pr create --fill");
    assert_eq!(rows[1].4, "|n1-folder");
    assert!(rows[4].1.starts_with('◆'), "{rows:#?}");
    assert_eq!(rows[4].4, "|2 windows");
    assert_eq!(rows[3].2, "thread idle · idle");
    assert!(rows[5].3 && rows[6].3 && rows[5].1.starts_with('○'));
    // It opens on the first thread that needs you.
    assert_eq!(list_selected(&output).as_deref(), Some("t:n1"));
}

#[test]
fn with_no_one_needing_you_the_list_opens_on_the_thread_after_this_one() {
    let world = World::new("");
    let here = world.session_of(&agents_turn(0, true));
    let threads = vec![
        (info("here", false, false, 1, 10), Some(here.clone())),
        (info("other", true, false, 0, 20), None),
    ];
    let mut scripts = world.threads(threads, &[(1, "here")]);
    assert!(scripts.key_from(Some(1), "ctrl+b", Some(&here), size()));
    assert_eq!(
        list_selected(&scripts.take_output()).as_deref(),
        Some("t:other")
    );
    // From the home screen (no thread): no ▶ row.
    assert!(scripts.key_from(Some(2), "ctrl+b", None, size()));
    let rows = list_rows(&scripts.take_output());
    assert!(rows.iter().all(|r| !r.4.starts_with('▶')), "{rows:#?}");
}

#[test]
fn subagents_nest_under_their_thread_and_finished_ones_fold_into_n_done() {
    let world = World::new("");
    let running = world.session_of(&agents_turn(2, false));
    let finished = world.session_of(&agents_turn(3, true));
    let threads = vec![
        (info("r", true, false, 1, 10), Some(running.clone())),
        (info("f", false, false, 0, 20), Some(finished)),
    ];
    let mut scripts = world.threads(threads, &[(1, "r"), (2, "r")]);
    assert!(scripts.key_from(Some(1), "ctrl+b", Some(&running), size()));
    assert!(scripts.key_from(Some(2), "ctrl+b", Some(&running), size()));
    let rows = list_rows(&scripts.take_output());
    assert_eq!(
        ids(&rows),
        ["t:r", "a:r:toolu_t1", "a:r:toolu_t2", "t:f", "f:f"]
    );
    assert_eq!(rows[4].1, "✓ 3 done");
    // Enter on the fold opens it, in this window only.
    let fold = Some("f:f".to_string());
    assert!(scripts.view_key_from(Some(1), "threads", "enter", Some(&running), size(), fold));
    let output = scripts.take_output();
    let rows = list_rows(&output);
    assert_eq!(rows[4].1, "✓ 3 done ▾");
    assert_eq!(
        &ids(&rows)[5..],
        ["a:f:toolu_t1", "a:f:toolu_t2", "a:f:toolu_t3"]
    );
    assert_eq!(rows[5].2, "say hello in language 1 · Hello.");
    // The other window's list redraws folded.
    std::thread::sleep(Duration::from_millis(300));
    scripts.dispatch(&serde_json::json!({"kind": "turn_started"}), Some(&running));
    scripts.take_output();
    std::thread::sleep(Duration::from_millis(300));
    scripts.run_timers();
    let ui = scripts.take_output();
    let windows = scripts.take_windows();
    let mut drawn: Vec<(u64, usize)> = (ui.iter())
        .filter_map(|u| match &u.piece {
            UiPiece::List { rows, .. } => Some((windows[&u.ui_id], rows.len())),
            _ => None,
        })
        .collect();
    drawn.sort();
    assert_eq!(drawn, [(1, 8), (2, 5)]);
}

#[test]
fn enter_goes_to_a_thread_or_into_a_subagent_here_or_in_another_thread() {
    let world = World::new("");
    let here = world.session_of(&agents_turn(1, false));
    let other = world.session_of(&agents_turn(1, false));
    let threads = vec![
        (info("here", true, false, 1, 10), Some(here.clone())),
        (info("other", true, false, 0, 20), Some(other)),
    ];
    let mut scripts = world.threads(threads, &[(1, "here")]);
    let enter = |scripts: &mut Scripts, row: &str| {
        assert!(scripts.key_from(Some(1), "ctrl+b", Some(&here), size()));
        scripts.take_output();
        let row = Some(row.to_string());
        assert!(scripts.view_key_from(Some(1), "threads", "enter", Some(&here), size(), row));
        let pieces: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
        assert_eq!(
            pieces[0],
            UiPiece::Close {
                key: "threads".into()
            },
            "{pieces:?}"
        );
        pieces.get(1).cloned()
    };
    let open_agent = |arg: &str, session: Option<&str>| UiPiece::Action {
        name: h7_protocol::Action::OpenAgent,
        arg: Some(arg.into()),
        session_id: session.map(Into::into),
        back: Some("ctrl+b".into()),
    };
    assert_eq!(enter(&mut scripts, "t:here"), None);
    assert_eq!(
        enter(&mut scripts, "t:other"),
        Some(UiPiece::Action {
            name: h7_protocol::Action::OpenSession,
            arg: Some("other".into()),
            session_id: None,
            back: None,
        })
    );
    assert_eq!(
        enter(&mut scripts, "a:here:toolu_t1"),
        Some(open_agent("toolu_t1", None))
    );
    assert_eq!(
        enter(&mut scripts, "a:other:toolu_t1"),
        Some(open_agent("toolu_t1", Some("other")))
    );
}

#[test]
fn enter_on_a_thread_or_agent_that_is_gone_says_so_and_redraws() {
    let world = World::new("");
    let here = world.session_of(&agents_turn(0, true));
    let mut scripts = world.threads(
        vec![(info("here", false, false, 1, 10), Some(here.clone()))],
        &[(1, "here")],
    );
    assert!(scripts.key_from(Some(1), "ctrl+b", Some(&here), size()));
    scripts.take_output();
    for (row, said) in [
        ("t:gone", "that thread is gone"),
        ("a:here:toolu_x", "that agent is gone"),
    ] {
        let row = Some(row.to_string());
        assert!(scripts.view_key_from(Some(1), "threads", "enter", Some(&here), size(), row));
        let output = scripts.take_output();
        assert!(
            output
                .iter()
                .any(|u| matches!(&u.piece, UiPiece::Notice { text, .. } if text == said)),
            "{output:?}"
        );
        assert!(
            output
                .iter()
                .any(|u| matches!(u.piece, UiPiece::List { .. }))
        );
    }
}

#[test]
fn the_list_draws_with_no_threads_and_with_fifteen_threads_of_fifteen_agents() {
    let world = World::new("");
    let mut scripts = world.threads(vec![], &[(1, "none")]);
    assert!(scripts.key_from(Some(1), "ctrl+b", None, size()));
    let output = scripts.take_output();
    assert_eq!(errors(&output), Vec::<String>::new());
    let Some(UiPiece::List { rows, empty, .. }) = output.last().map(|u| &u.piece) else {
        panic!("{output:?}");
    };
    assert!(rows.is_empty());
    assert_eq!(
        empty.as_deref(),
        Some("no threads yet: ctrl+r opens a chat")
    );
    for finish in [true, false] {
        let session = world.session_of(&agents_turn(15, finish));
        let threads = (0..15)
            .map(|i| {
                (
                    info(&format!("t{i}"), !finish, false, 0, i),
                    Some(session.clone()),
                )
            })
            .collect();
        let mut scripts = world.threads(threads, &[(1, "t0")]);
        assert!(scripts.key_from(Some(1), "ctrl+b", Some(&session), size()));
        let output = scripts.take_output();
        assert_eq!(errors(&output), Vec::<String>::new());
        let rows = list_rows(&output);
        assert_eq!(rows.len(), if finish { 30 } else { 15 * 16 });
    }
}

#[test]
fn a_closed_window_drops_its_list_and_one_closed_with_ctrl_c_stays_closed() {
    let world = World::new("");
    let here = world.session_of(&agents_turn(0, true));
    let threads: Shared = Arc::new(std::sync::Mutex::new(vec![(
        info("here", false, false, 1, 10),
        Some(here.clone()),
    )]));
    let (mut scripts, windows) =
        world.threads_in(Arc::clone(&threads), &[(1, "here"), (2, "here")]);
    assert!(scripts.key_from(Some(1), "ctrl+b", Some(&here), size()));
    assert!(scripts.key_from(Some(2), "ctrl+b", Some(&here), size()));
    // Window 1 closed it with Ctrl+C; window 2 went away.
    assert!(scripts.view_key_from(
        Some(1),
        "threads",
        h7_lua::CLOSED_KEY,
        Some(&here),
        size(),
        None
    ));
    windows.lock().unwrap().retain(|(w, _)| *w != 2);
    scripts.take_output();
    threads
        .lock()
        .unwrap()
        .push((info("new", true, false, 0, 20), None));
    scripts.dispatch(
        &serde_json::json!({"kind": "session_opened", "cwd": "/w"}),
        Some(&here),
    );
    std::thread::sleep(Duration::from_millis(300));
    scripts.run_timers();
    let output = scripts.take_output();
    assert!(
        !output
            .iter()
            .any(|u| matches!(u.piece, UiPiece::List { .. })),
        "{output:?}"
    );
}

// The tasks popup drew once, when opened: while Claude ticked todos off
// it kept showing the old list. The plan follows them, in the window that
// opened it, once a moment after a burst of events.
#[test]
fn the_open_plan_follows_todos_and_agents_in_this_window_only() {
    let world = World::new("");
    let session = world.session("subagents.jsonl");
    let mut scripts = world.threads(
        vec![(info("s", false, false, 2, 0), Some(session.clone()))],
        &[(1, "s"), (2, "s")],
    );
    assert!(scripts.key_from(Some(1), "ctrl+t", Some(&session), size()));
    scripts.take_output();
    let plans = |scripts: &mut Scripts| {
        std::thread::sleep(Duration::from_millis(300));
        scripts.run_timers();
        let output = scripts.take_output();
        let windows = scripts.take_windows();
        assert!(errors(&output).is_empty(), "{:?}", errors(&output));
        (output.iter())
            .filter(|u| matches!(u.piece, UiPiece::List { .. }))
            .map(|u| windows.get(&u.ui_id).copied())
            .collect::<Vec<_>>()
    };
    let todos = serde_json::json!({"kind": "todos", "todos": []});
    let agent = serde_json::json!({"kind": "agent", "agent": {"id": "toolu_task1"}});
    scripts.dispatch(&todos, Some(&session));
    scripts.dispatch(&agent, Some(&session));
    assert_eq!(plans(&mut scripts), [Some(1)]);
    // Closed, it stays closed.
    scripts.view_key_from(Some(1), "plan", "esc", Some(&session), size(), None);
    scripts.take_output();
    scripts.dispatch(&todos, Some(&session));
    assert_eq!(plans(&mut scripts), []);
}

// R2-1: the TUI closed the popup on Ctrl+C without telling the script,
// which drew it again on the next todo and kept taking keys.
#[test]
fn a_plan_the_window_closed_stays_closed_and_takes_no_keys() {
    let world = World::new("");
    let session = world.session("subagents.jsonl");
    let mut scripts = world.threads(
        vec![(info("s", false, false, 1, 0), Some(session.clone()))],
        &[(1, "s")],
    );
    assert!(scripts.key_from(Some(1), "ctrl+t", Some(&session), size()));
    scripts.take_output();
    assert!(scripts.view_key_from(
        Some(1),
        "plan",
        h7_lua::CLOSED_KEY,
        Some(&session),
        size(),
        None
    ));
    assert!(errors(&scripts.take_output()).is_empty());
    // The view is gone: keys no longer reach it.
    assert!(!scripts.view_key_from(Some(1), "plan", "down", Some(&session), size(), None));
    let todos = serde_json::json!({"kind": "todos", "todos": []});
    scripts.dispatch(&todos, Some(&session));
    std::thread::sleep(Duration::from_millis(300));
    scripts.run_timers();
    let output = scripts.take_output();
    assert!(
        !output
            .iter()
            .any(|u| matches!(u.piece, UiPiece::List { .. })),
        "{output:?}"
    );
    // Ctrl+T opens it again.
    assert!(scripts.key_from(Some(1), "ctrl+t", Some(&session), size()));
    assert!(
        scripts
            .take_output()
            .iter()
            .any(|u| matches!(u.piece, UiPiece::List { .. }))
    );
}

/// The status segment's text after the session's latest event.
fn status_text(scripts: &mut Scripts, session: &Session) -> String {
    scripts.dispatch(&Event::Todos { todos: vec![] }, Some(session));
    let output = scripts.take_output();
    assert!(errors(&output).is_empty(), "{:?}", errors(&output));
    match output.iter().rev().find_map(|u| match &u.piece {
        UiPiece::Status { text, .. } => Some(text.clone()),
        _ => None,
    }) {
        Some(text) => text,
        None => panic!("no status: {output:?}"),
    }
}

// The owner, with 15 subagents: the segment kept "15 agents · 15 done"
// for the rest of the chat. It shows the agents at work, then the batch's
// result briefly, fading out.
#[test]
fn the_status_line_shows_agents_at_work_then_the_batch_briefly() {
    let world = World::new("[plugins.status]\ndone_seconds = 0\n");
    let mut scripts = world.scripts();
    let running = world.session_of(&agents_turn(3, false));
    let text = status_text(&mut scripts, &running);
    assert!(text.ends_with("│   ⠋ 3 running  ctrl+b"), "{text}");
    assert!(!text.contains("agents"), "{text}");

    let finished = world.session_of(&agents_turn(3, true));
    scripts.dispatch(&Event::Todos { todos: vec![] }, Some(&finished));
    let output = scripts.take_output();
    let Some(UiPiece::Status { text, spans, .. }) = output.iter().map(|u| &u.piece).next_back()
    else {
        panic!("no status: {output:?}");
    };
    assert!(text.ends_with("│   ✓ 3 done"), "{text}");
    let done = spans
        .as_ref()
        .unwrap()
        .iter()
        .find(|s| s.text == " 3 done")
        .unwrap();
    let anim = done
        .style
        .as_ref()
        .and_then(|s| s.anim.as_ref())
        .expect("a fade");
    assert_eq!(anim.kind, Some(AnimKind::Fade));
    assert_eq!(anim.to.as_deref(), Some("bg"));
    // The separator before it fades with it.
    let bar = (spans.as_ref().unwrap().iter())
        .find(|s| s.text.contains('│'))
        .unwrap();
    assert_eq!(bar.style.as_ref().and_then(|s| s.anim.as_ref()), Some(anim));
    // Its time is up (0 s here): the next event leaves it out.
    let text = status_text(&mut scripts, &finished);
    assert!(!text.contains("done"), "{text}");
}

/// The working words the bundled scripts keep for clients.
fn words_piece(scripts: &Scripts) -> (Vec<String>, Option<u64>, Option<Style>) {
    scripts
        .lasting()
        .into_iter()
        .find_map(|u| match u.piece {
            UiPiece::Words {
                words,
                every_ms,
                style,
            } => Some((words, every_ms, style)),
            _ => None,
        })
        .expect("a words piece")
}

#[test]
fn working_words_take_thinkings_place_and_fade_in() {
    let (words, every_ms, style) = words_piece(&World::new("").scripts());
    assert!(words.len() >= 20, "{words:?}");
    assert!(words.contains(&"Pondering".to_string()));
    assert!(!words.contains(&"Thinking".to_string()));
    assert_eq!(every_ms, Some(4000));
    let anim = style.and_then(|s| s.anim).expect("an anim");
    assert_eq!(anim.kind, Some(AnimKind::Fade));
}

#[test]
fn working_words_come_from_config_toml() {
    // Replaced, then one a turn.
    let config = "[plugins.working]\nwords = [\"Plotting\", \"Scheming\"]\nevery_s = 0\n";
    let (words, every_ms, _) = words_piece(&World::new(config).scripts());
    assert_eq!(words, ["Plotting", "Scheming"]);
    assert_eq!(every_ms, None);
    // Below zero, as before: one a turn; and no upper bound.
    let config = "[plugins.working]\nevery_s = -1\n";
    let (_, every_ms, _) = words_piece(&World::new(config).scripts());
    assert_eq!(every_ms, None);
    let config = "[plugins.working]\nevery_s = 7200\n";
    let (_, every_ms, _) = words_piece(&World::new(config).scripts());
    assert_eq!(every_ms, Some(7_200_000));
    // Extended, every 2.5s.
    let config = "[plugins.working]\nextra_words = [\"Yak-shaving\"]\nevery_s = 2.5\n";
    let (words, every_ms, _) = words_piece(&World::new(config).scripts());
    assert_eq!(words.last().map(String::as_str), Some("Yak-shaving"));
    assert!(words.contains(&"Pondering".to_string()));
    assert_eq!(every_ms, Some(2500));
    // One word for a list; the old [working] table still counts.
    let config = "[working]\nwords = \"Plotting\"\n";
    let world = World::new(config);
    let mut scripts = Scripts::load_with(Setup {
        bundled: bundled(),
        manifests: manifests(),
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    let notes = format!("{:?}", scripts.take_output());
    assert!(
        notes.contains("h7/legacy_setting: words is read from [working]"),
        "{notes}"
    );
    let (words, every_ms, _) = words_piece(&scripts);
    assert_eq!(words, ["Plotting"]);
    assert_eq!(every_ms, Some(4000));
}

#[test]
fn without_the_working_plugin_the_client_keeps_its_own_word() {
    let world = World::new("");
    let scripts = Scripts::load_with(Setup {
        bundled: bundled(),
        manifests: manifests(),
        disabled: vec!["working".into()],
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    let (words, every_ms, style) = words_piece(&scripts);
    assert!(words.is_empty());
    assert_eq!((every_ms, style), (None, None));
}

// Item 10: the effort H7 set shows beside the model.
#[test]
fn the_status_line_shows_the_effort_beside_the_model() {
    let world = World::new("");
    let session = world.session("text.jsonl");
    let mut scripts = world.scripts();
    let before = status_text(&mut scripts, &session);
    assert!(!before.contains("high"), "{before}");
    session.set_effort("high").unwrap();
    let after = status_text(&mut scripts, &session);
    assert!(after.starts_with("fable 5.2 high"), "{after}");
}

// #685: whether a /goal is on shows, and that it was met, briefly.
#[test]
fn the_status_line_shows_a_goal_then_that_it_was_met() {
    let world = World::new("[plugins.status]\ndone_seconds = 0\n");
    let session = world.session("text.jsonl");
    let mut scripts = world.scripts();
    let before = status_text(&mut scripts, &session);
    assert!(!before.contains("goal"), "{before}");
    let goal = |state| Event::Goal {
        condition: "tests pass".into(),
        state,
        reason: None,
    };
    for state in [GoalState::Set, GoalState::Unmet] {
        scripts.dispatch(&goal(state), Some(&session));
        let text = status_text(&mut scripts, &session);
        assert!(text.ends_with(" · ◎ goal"), "{text}");
    }
    scripts.dispatch(&goal(GoalState::Met), Some(&session));
    let output = scripts.take_output();
    let Some(UiPiece::Status { text, spans, .. }) = output.iter().map(|u| &u.piece).next_back()
    else {
        panic!("no status: {output:?}");
    };
    assert!(text.ends_with(" · ✓ goal met"), "{text}");
    let met = (spans.as_ref().unwrap().iter())
        .find(|s| s.text == " goal met")
        .unwrap();
    let anim = met.style.as_ref().and_then(|s| s.anim.as_ref());
    assert_eq!(anim.and_then(|a| a.kind), Some(AnimKind::Fade));
    // Its time is up (0 s here): the next event leaves it out.
    let text = status_text(&mut scripts, &session);
    assert!(!text.contains("goal"), "{text}");
    // A cleared goal shows nothing.
    scripts.dispatch(&goal(GoalState::Set), Some(&session));
    scripts.dispatch(&goal(GoalState::Cleared), Some(&session));
    let text = status_text(&mut scripts, &session);
    assert!(!text.contains("goal"), "{text}");
}

// Item 10: `/model` asks for the effort after the model; `/model opus
// high` sets both and says when the effort applies.
#[test]
fn model_then_effort_and_both_at_once() {
    let world = World::new("");
    let session = world.session("text.jsonl");
    let mut scripts = world.scripts();
    assert!(scripts.run_command("model", "", Some(&session)));
    let output = scripts.take_output();
    let model_pick = output.last().unwrap().ui_id.clone();
    assert!(scripts.reply(&model_pick, Some(0)));
    let output = scripts.take_output();
    let UiPiece::Pick { title, options } = &output.last().unwrap().piece else {
        panic!("no effort pick: {output:?}");
    };
    assert_eq!(title, "effort");
    let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
    // No effort set: the first row keeps the CLI's default, and is where
    // the list starts, so Enter changes nothing.
    assert_eq!(labels, ["default", "low", "medium", "high", "xhigh", "max"]);
    let current: Vec<bool> = options.iter().map(|o| o.current == Some(true)).collect();
    assert_eq!(current, [true, false, false, false, false, false]);
    let effort_pick = output.last().unwrap().ui_id.clone();
    assert!(scripts.reply(&effort_pick, Some(0)));
    assert_eq!(session.status().effort, None);
    assert!(scripts.take_output().is_empty());

    assert!(scripts.run_command("model", "", Some(&session)));
    let model_pick = scripts.take_output().last().unwrap().ui_id.clone();
    assert!(scripts.reply(&model_pick, Some(0)));
    let effort_pick = scripts.take_output().last().unwrap().ui_id.clone();
    assert!(scripts.reply(&effort_pick, Some(4)));
    assert_eq!(session.status().effort.as_deref(), Some("xhigh"));
    let notices: Vec<String> = (scripts.take_output().into_iter())
        .filter_map(|u| match u.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(notices, ["effort xhigh: from your next message"]);

    // An effort set: the list is the efforts, that one marked.
    assert!(scripts.run_command("model", "", Some(&session)));
    let model_pick = scripts.take_output().last().unwrap().ui_id.clone();
    assert!(scripts.reply(&model_pick, Some(0)));
    let output = scripts.take_output();
    let UiPiece::Pick { options, .. } = &output.last().unwrap().piece else {
        panic!("no effort pick: {output:?}");
    };
    let marked: Vec<&str> = (options.iter())
        .filter(|o| o.current == Some(true))
        .map(|o| o.label.as_str())
        .collect();
    assert_eq!(marked, ["xhigh"]);
    // `default` is still there, to leave the effort to the CLI again.
    assert_eq!(options.len(), 6);
    assert_eq!(options[0].label, "default");
    assert!(scripts.reply(&output.last().unwrap().ui_id.clone(), None));

    assert!(scripts.run_command("model", "sonnet low", Some(&session)));
    assert_eq!(session.status().effort.as_deref(), Some("low"));
    // Back to the CLI's own.
    assert!(scripts.run_command("model", "sonnet default", Some(&session)));
    assert_eq!(session.status().effort, None);
    scripts.take_output();
    // The model list dismissed: nothing more is asked.
    assert!(scripts.run_command("model", "", Some(&session)));
    let pick = scripts.take_output().last().unwrap().ui_id.clone();
    assert!(scripts.reply(&pick, None));
    assert!(scripts.take_output().is_empty());

    // A full model id is none of the aliases: picking opus switches to it.
    // (The running CLI answers a switch a moment later.)
    let model_is = |want: &str| {
        (0..250).any(|_| {
            let now = session.status().model.as_deref() == Some(want);
            if !now {
                std::thread::sleep(Duration::from_millis(20));
            }
            now
        })
    };
    assert!(scripts.run_command("model", "claude-opus-5-5", Some(&session)));
    assert!(model_is("claude-opus-5-5"));
    assert!(scripts.run_command("model", "", Some(&session)));
    let output = scripts.take_output();
    let UiPiece::Pick { options, .. } = &output.last().unwrap().piece else {
        panic!("no model pick: {output:?}");
    };
    assert!(options.iter().all(|o| o.current != Some(true)));
    assert!(scripts.reply(&output.last().unwrap().ui_id.clone(), Some(1)));
    assert!(model_is("opus"), "{:?}", session.status().model);
}

// `/mode` and `/model <model> <effort>` take only names they know: a typo
// would be kept by a chat without a running claude and break its next
// launch. (This chat's claude runs, so a good mode changes when Claude
// confirms it.)
#[test]
fn mode_and_effort_typos_are_refused_and_case_does_not_matter() {
    let world = World::new("");
    let session = world.session("text.jsonl");
    let mut scripts = world.scripts();
    let notices = |scripts: &mut Scripts| -> Vec<String> {
        (scripts.take_output().into_iter())
            .filter_map(|u| match u.piece {
                UiPiece::Notice { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    };
    let mode = session.status().mode;
    assert!(scripts.run_command("mode", "plna", Some(&session)));
    assert_eq!(
        notices(&mut scripts),
        ["mode is one of default, acceptEdits, plan, auto, bypassPermissions"]
    );
    assert_eq!(session.status().mode, mode);
    // Any case: set as `acceptEdits` (Claude confirms it later), no error.
    assert!(scripts.run_command("mode", "AcceptEdits", Some(&session)));
    assert_eq!(notices(&mut scripts), Vec::<String>::new());

    let model = session.status().model;
    assert!(scripts.run_command("model", "sonnet hgih", Some(&session)));
    assert_eq!(
        notices(&mut scripts),
        ["effort is one of default, low, medium, high, xhigh, max, not hgih"]
    );
    assert_eq!(session.status().model, model);
}

/// What a `/model` showed last: its pick's title, labels and descriptions.
fn last_pick(scripts: &mut Scripts) -> Option<(String, Vec<String>, Vec<String>, String)> {
    let output = scripts.take_output();
    let last = output.last()?;
    let UiPiece::Pick { title, options } = &last.piece else {
        return None;
    };
    Some((
        title.clone(),
        options.iter().map(|o| o.label.clone()).collect(),
        options
            .iter()
            .map(|o| o.description.clone().unwrap_or_default())
            .collect(),
        last.ui_id.clone(),
    ))
}

/// A thread on an agent of id `fake` that offers `catalog`.
fn on_agent(world: &World, catalog: Catalog) -> Session {
    let fake = FakeBackend::new("fake").with_catalog(catalog);
    Session::on_backend(Arc::new(fake), world.chat.clone())
}

// `/model` lists the thread's agent's own models (session:catalog()), the
// hidden ones left out, and after one the efforts that model takes; a
// model that takes none is asked none.
#[test]
fn the_model_list_is_the_agents_own() {
    let world = World::new("");
    let model = |id: &str, efforts: &[&str], hidden: bool| ModelInfo {
        id: id.into(),
        name: id.into(),
        description: format!("about {id}"),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        hidden,
        ..ModelInfo::default()
    };
    let session = on_agent(
        &world,
        Catalog {
            models: vec![
                model("big", &["low", "high"], false),
                model("small", &[], false),
                model("secret", &["low"], true),
            ],
            ..Catalog::default()
        },
    );
    let mut scripts = world.scripts();

    assert!(scripts.run_command("model", "", Some(&session)));
    let (title, labels, descriptions, pick) = last_pick(&mut scripts).expect("a model pick");
    assert_eq!(title, "model");
    assert_eq!(labels, ["default", "big", "small"]);
    assert_eq!(descriptions[1], "about big");
    assert!(scripts.reply(&pick, Some(1)));
    assert_eq!(session.status().model.as_deref(), Some("big"));
    let (title, labels, _, pick) = last_pick(&mut scripts).expect("an effort pick");
    assert_eq!(title, "effort");
    assert_eq!(labels, ["default", "low", "high"]);
    assert!(scripts.reply(&pick, Some(2)));
    assert_eq!(session.status().effort.as_deref(), Some("high"));
    scripts.take_output();

    // `small` takes no effort: nothing more is asked.
    assert!(scripts.run_command("model", "", Some(&session)));
    let (_, _, _, pick) = last_pick(&mut scripts).expect("a model pick");
    assert!(scripts.reply(&pick, Some(2)));
    assert_eq!(session.status().model.as_deref(), Some("small"));
    assert!(last_pick(&mut scripts).is_none());

    // A typed effort is checked against the model's own.
    assert!(scripts.run_command("model", "big max", Some(&session)));
    let notices: Vec<String> = (scripts.take_output().into_iter())
        .filter_map(|u| match u.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(notices, ["effort is one of default, low, high, not max"]);
    assert_eq!(session.status().model.as_deref(), Some("small"));
}

// An agent that lists no models gets no Claude list: `/model` says so,
// and a typed name still sets it.
#[test]
fn an_agent_that_lists_no_models_takes_a_typed_one() {
    let world = World::new("");
    let session = on_agent(&world, Catalog::default());
    let mut scripts = world.scripts();
    assert!(scripts.run_command("model", "", Some(&session)));
    let output = scripts.take_output();
    let notices: Vec<&str> = (output.iter())
        .filter_map(|u| match &u.piece {
            UiPiece::Notice { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(notices, ["fake lists no models: /model <name> sets one"]);
    assert!(
        !output
            .iter()
            .any(|u| matches!(u.piece, UiPiece::Pick { .. }))
    );
    assert!(scripts.run_command("model", "gpt-x", Some(&session)));
    assert_eq!(session.status().model.as_deref(), Some("gpt-x"));
}

/// The git plugin's top segment after `opened` in `dir`: its text, or
/// `None` when it sent nothing.
fn branch_shown(world: &World, scripts: &mut Scripts, dir: &Path, kind: &str) -> Option<String> {
    let session = world.core.open(Open::New(dir.to_path_buf())).unwrap();
    let event = serde_json::json!({"kind": kind, "cwd": dir});
    scripts.dispatch(&event, Some(&session));
    let output = scripts.take_output();
    assert!(errors(&output).is_empty(), "{:?}", errors(&output));
    output.into_iter().find_map(|u| match u.piece {
        UiPiece::Status {
            key, text, slot, ..
        } if key == "git.luau" => {
            assert_eq!(slot, Some(h7_protocol::Slot::Top));
            Some(text)
        }
        _ => None,
    })
}

// Item 9: the branch at the top right is the git plugin's: it looks up the
// tree for `.git`, follows a worktree's `.git` file, and shows nothing
// outside a repository.
#[test]
fn the_git_plugin_shows_the_branch_up_the_tree_and_in_worktrees() {
    let world = World::new("");
    let mut scripts = world.scripts();
    let root = world.chat.join("repo");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(root.join("src/deep")).unwrap();
    fs::write(root.join(".git/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
    let shown = branch_shown(&world, &mut scripts, &root.join("src/deep"), "opened");
    assert_eq!(shown.as_deref(), Some("feature/x"));

    // A detached head: its commit, short; seen after a turn.
    fs::write(root.join(".git/HEAD"), "0123456789abcdef\n").unwrap();
    let shown = branch_shown(&world, &mut scripts, &root, "turn_ended");
    assert_eq!(shown.as_deref(), Some("0123456"));
    // Nothing changed: nothing is sent.
    assert_eq!(
        branch_shown(&world, &mut scripts, &root, "turn_ended"),
        None
    );

    // A worktree: `.git` is a file pointing at its HEAD, relative or not.
    let wt_git = root.join(".git/worktrees/wt");
    fs::create_dir_all(&wt_git).unwrap();
    fs::write(wt_git.join("HEAD"), "ref: refs/heads/wt-branch\n").unwrap();
    let wt = world.chat.join("wt");
    fs::create_dir_all(&wt).unwrap();
    fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_git.display())).unwrap();
    let shown = branch_shown(&world, &mut scripts, &wt, "opened");
    assert_eq!(shown.as_deref(), Some("wt-branch"));
    let near = root.join("near");
    fs::create_dir_all(&near).unwrap();
    fs::write(near.join(".git"), "gitdir: ../.git/worktrees/wt\r\n").unwrap();
    let shown = branch_shown(&world, &mut scripts, &near, "opened");
    assert_eq!(shown.as_deref(), Some("wt-branch"));
}

#[test]
fn outside_a_repository_the_git_plugin_shows_nothing() {
    let world = World::new("");
    let mut scripts = world.scripts();
    // The temp folder is not in a repository (if the machine's temp folder
    // were, this test would say so).
    let outside = world.chat.join("plain");
    fs::create_dir_all(&outside).unwrap();
    assert_eq!(branch_shown(&world, &mut scripts, &outside, "opened"), None);
    // A folder that leaves a repository: the segment goes.
    let repo = world.chat.join("r");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    assert_eq!(
        branch_shown(&world, &mut scripts, &repo, "opened").as_deref(),
        Some("main")
    );
    fs::remove_dir_all(repo.join(".git")).unwrap();
    assert_eq!(
        branch_shown(&world, &mut scripts, &repo, "turn_ended").as_deref(),
        Some("")
    );
}

// A reftable repository's HEAD is a stub naming `.invalid`: not a branch.
#[test]
fn the_git_plugin_shows_no_branch_for_a_reftable_stub() {
    let world = World::new("");
    let mut scripts = world.scripts();
    let repo = world.chat.join("reftable");
    fs::create_dir_all(repo.join(".git/reftable")).unwrap();
    fs::write(repo.join(".git/HEAD"), "ref: refs/heads/.invalid\n").unwrap();
    assert_eq!(branch_shown(&world, &mut scripts, &repo, "opened"), None);
}

/// A stand-in for the server's model access: every default plugin is let,
/// and the calls are only recorded.
#[derive(Default)]
struct FakeModel {
    started: std::sync::Mutex<Vec<(u64, h7_core::Completion)>>,
}

impl FakeModel {
    fn access(self: &Arc<Self>) -> h7_lua::ModelAccess {
        let started = Arc::clone(self);
        h7_lua::ModelAccess {
            allowed: Arc::new(|_: &h7_lua::PluginId| true),
            allow: Arc::new(|_: &h7_lua::PluginId| {}),
            start: Arc::new(move |id, completion, _| {
                started.started.lock().unwrap().push((id, completion))
            }),
        }
    }

    fn calls(&self) -> Vec<(u64, h7_core::Completion)> {
        self.started.lock().unwrap().clone()
    }
}

impl World {
    /// The bundled scripts with a model, seeing `session`'s chat with its
    /// H7 name as the core has it.
    fn scripts_with_model(&self, model: &Arc<FakeModel>, session: &Session) -> Scripts {
        let chat = session.status().session_id.expect("a chat id");
        let core = Arc::clone(&self.core);
        let mut scripts = Scripts::load_with(Setup {
            bundled: bundled(),
            manifests: manifests(),
            core: Some(Arc::clone(&self.core)),
            sessions: Some(Arc::new(move || {
                let name = core.chat_extras().get(&chat).and_then(|e| e.name.clone());
                vec![SessionInfo {
                    session_id: "s".into(),
                    chat_id: Some(chat.clone()),
                    cwd: "c".into(),
                    mode: "default".into(),
                    name,
                    ..SessionInfo::default()
                }]
            })),
            model: Some(model.access()),
            ..Setup::default()
        });
        assert_eq!(scripts.take_output(), []);
        scripts
    }
}

/// The notices scripts showed (errors among them), other pieces dropped.
fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|u| match u.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// One exchange as the server dispatches it: the user's message,
/// Claude's reply, the end of the turn.
fn exchange(scripts: &mut Scripts, session: &Session, user: &str, reply: &str) {
    scripts.dispatch(&Event::User { text: user.into() }, Some(session));
    scripts.dispatch(&Event::Text { text: reply.into() }, Some(session));
    scripts.dispatch(&turn_ended(), Some(session));
}

fn turn_ended() -> Event {
    Event::TurnEnded {
        usage: serde_json::Value::Null,
        cost_usd: 0.0,
        duration_ms: 1,
        context_used: 0,
        context_window: 0,
        is_error: false,
    }
}

// Item 8: the chat is named after the first exchange, checked again every
// `autotitle.every` turns, and left alone once the user names it.
#[test]
fn autotitle_names_the_chat_then_follows_the_topic_until_the_user_names_it() {
    let world = World::new("[autotitle]\nevery = 2\n");
    let session = world.session("text.jsonl");
    let chat = session.status().session_id.unwrap();
    let model = Arc::new(FakeModel::default());
    let mut scripts = world.scripts_with_model(&model, &session);
    let name = || {
        world
            .core
            .chat_extras()
            .get(&chat)
            .and_then(|e| e.name.clone())
    };

    exchange(&mut scripts, &session, "go", "pong");
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    let (id, ask) = &calls[0];
    assert_eq!((ask.model.as_str(), ask.max_tokens), ("haiku", 24));
    assert!(
        ask.prompt.starts_with("Write a title of 3 to 6 words"),
        "{}",
        ask.prompt
    );
    assert!(
        ask.prompt.ends_with("User: go\n\nAssistant: pong"),
        "{}",
        ask.prompt
    );
    // Asked once, even if the turn ends again before the answer.
    scripts.dispatch(&turn_ended(), Some(&session));
    assert_eq!(model.calls().len(), 1);
    assert!(scripts.completed(*id, Ok("Title: \"Checking the ping test.\"\nmore".into())));
    assert_eq!(name().as_deref(), Some("Checking the ping test"));

    // Turn 2: not yet. Turn 3: is it still about that?
    exchange(&mut scripts, &session, "now the docs", "pong");
    assert_eq!(model.calls().len(), 1);
    exchange(&mut scripts, &session, "write the README", "done");
    let calls = model.calls();
    assert_eq!(calls.len(), 2);
    let (id, ask) = &calls[1];
    assert!(
        ask.prompt.contains("is titled \"Checking the ping test\""),
        "{}",
        ask.prompt
    );
    assert!(
        ask.prompt
            .contains("User: now the docs\n\nAssistant: pong\n\nUser: write the README"),
        "{}",
        ask.prompt
    );
    assert!(!ask.prompt.contains("User: go"), "{}", ask.prompt);
    assert!(scripts.completed(*id, Ok("Writing the README docs".into())));
    assert_eq!(name().as_deref(), Some("Writing the README docs"));
    assert_eq!(notices(&mut scripts), Vec::<String>::new());

    // The user names it: never again.
    world.core.rename_chat(&chat, "Mine").unwrap();
    exchange(&mut scripts, &session, "more", "ok");
    exchange(&mut scripts, &session, "and more", "ok");
    assert_eq!(model.calls().len(), 2);
    assert_eq!(name().as_deref(), Some("Mine"));
}

#[test]
fn autotitle_leaves_a_named_chat_alone_and_survives_no_answer() {
    let world = World::new("");
    let session = world.session("text.jsonl");
    let chat = session.status().session_id.unwrap();
    let model = Arc::new(FakeModel::default());

    let mut scripts = world.scripts_with_model(&model, &session);
    // No exchange seen yet: nothing to name it from.
    scripts.dispatch(&turn_ended(), Some(&session));
    assert!(model.calls().is_empty());
    exchange(&mut scripts, &session, "go", "pong");
    let (id, _) = model.calls()[0].clone();
    assert!(scripts.completed(id, Err("no answer in 60s".into())));
    // No answer: it asks again after the next turn; an empty one names nothing.
    scripts.dispatch(&turn_ended(), Some(&session));
    let (again, _) = model.calls()[1].clone();
    assert!(scripts.completed(again, Ok("  ".into())));
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    assert_eq!(
        world
            .core
            .chat_extras()
            .get(&chat)
            .and_then(|e| e.name.clone()),
        None
    );

    world.core.rename_chat(&chat, "Named before").unwrap();
    let model = Arc::new(FakeModel::default());
    let mut fresh = world.scripts_with_model(&model, &session);
    exchange(&mut fresh, &session, "go", "pong");
    assert!(model.calls().is_empty());
}

// Text is cut by bytes; a cut never splits a character, so the prompt
// reaches the model whole and the chat is still named.
#[test]
fn autotitle_cuts_long_non_english_text_on_a_character_boundary() {
    let world = World::new("[autotitle]\nevery = 1\n");
    let session = world.session("text.jsonl");
    let chat = session.status().session_id.unwrap();
    let model = Arc::new(FakeModel::default());
    let mut scripts = world.scripts_with_model(&model, &session);
    let user = "中".repeat(600);
    // Byte 1500 is inside a character.
    let reply = format!("a{}", "中".repeat(600));

    exchange(&mut scripts, &session, &user, &reply);
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    let (id, ask) = &calls[0];
    assert!(!ask.prompt.contains('\u{FFFD}'), "{}", ask.prompt);
    assert!(ask.prompt.ends_with(" ..."), "{}", ask.prompt);
    // Four more turns while the model thinks, then the check sees them
    // all: more than it keeps, so it keeps the end of them.
    for _ in 0..4 {
        exchange(&mut scripts, &session, &user, &reply);
    }
    assert!(scripts.completed(*id, Ok("Chinese text".into())));
    exchange(&mut scripts, &session, &user, &reply);
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    let calls = model.calls();
    assert_eq!(calls.len(), 2);
    let ask = &calls[1].1;
    assert!(
        ask.prompt.contains("is titled \"Chinese text\""),
        "{}",
        ask.prompt
    );
    assert!(!ask.prompt.contains('\u{FFFD}'), "{}", ask.prompt);
    assert_eq!(
        world
            .core
            .chat_extras()
            .get(&chat)
            .and_then(|e| e.name.clone())
            .as_deref(),
        Some("Chinese text")
    );
}

// The first title sees what the user asked first, however long the chat
// grew before it was named: the rest of the room goes to the latest lines.
#[test]
fn autotitles_first_title_keeps_the_first_exchange_of_a_long_chat() {
    let world = World::new("");
    let session = world.session("text.jsonl");
    let model = Arc::new(FakeModel::default());
    let mut scripts = world.scripts_with_model(&model, &session);
    exchange(&mut scripts, &session, "fix the login button", "on it");
    let (first, _) = model.calls()[0].clone();
    // Long turns while the model thinks: far more than the prompt keeps.
    let long = "x".repeat(2000);
    for _ in 0..3 {
        exchange(&mut scripts, &session, &long, &long);
    }
    assert!(scripts.completed(first, Err("no answer in 60s".into())));
    scripts.dispatch(&turn_ended(), Some(&session));
    let calls = model.calls();
    assert_eq!(calls.len(), 2);
    let ask = &calls[1].1.prompt;
    assert!(
        ask.contains("User: fix the login button\n\nAssistant: on it\n\n...\n\n"),
        "{ask}"
    );
    assert!(ask.ends_with(" ..."), "{ask}");
    assert!(ask.len() < 6500, "{}", ask.len());
}

// A call that fails before it goes out does not leave the chat unnamed for
// good: the next turn asks again.
#[test]
fn autotitle_asks_again_after_a_call_that_failed_to_start() {
    let world = World::new("[autotitle]\nmodel = true\n");
    let session = world.session("text.jsonl");
    let model = Arc::new(FakeModel::default());
    let mut scripts = world.scripts_with_model(&model, &session);

    exchange(&mut scripts, &session, "go", "pong");
    assert_eq!(notices(&mut scripts).len(), 1);
    assert!(model.calls().is_empty());
    let config = world._temp.path().join("h7").join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, text.replace("model = true", "model = 'haiku'")).unwrap();
    exchange(&mut scripts, &session, "again", "pong");
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    assert_eq!(model.calls().len(), 1);
}

/// The default plugins over `session`, whose record is in `list` (a closed
/// thread's is not).
fn listed(
    world: &World,
    model: &Arc<FakeModel>,
    list: &Arc<std::sync::Mutex<Vec<SessionInfo>>>,
) -> Scripts {
    let (all, ids) = (Arc::clone(list), Arc::clone(list));
    let mut scripts = Scripts::load_with(Setup {
        bundled: bundled(),
        manifests: manifests(),
        core: Some(Arc::clone(&world.core)),
        sessions: Some(Arc::new(move || all.lock().unwrap().clone())),
        id_of: Some(Arc::new(move |_: &Session| {
            ids.lock().unwrap().first().map(|i| i.session_id.clone())
        })),
        model: Some(model.access()),
        ..Setup::default()
    });
    assert_eq!(scripts.take_output(), []);
    scripts
}

// The answer came once the thread was closed: the plugin did not find it in
// the list, took it for one without a name, and put its title over the
// user's.
#[test]
fn autotitle_keeps_the_users_name_of_a_thread_closed_before_the_answer() {
    let world = World::new("");
    let session = world.session("text.jsonl");
    let chat = session.status().session_id.unwrap();
    let model = Arc::new(FakeModel::default());
    let list = Arc::new(std::sync::Mutex::new(vec![SessionInfo {
        chat_id: Some(chat.clone()),
        ..info("s", false, false, 1, 0)
    }]));
    let mut scripts = listed(&world, &model, &list);
    exchange(&mut scripts, &session, "go", "pong");
    let (id, _) = model.calls()[0].clone();

    world.core.rename_chat(&chat, "Mine").unwrap();
    list.lock().unwrap().clear();
    assert!(scripts.completed(id, Ok("A title".into())));
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    assert_eq!(
        world.core.chat_extras()[&chat].name.as_deref(),
        Some("Mine")
    );
}

// A change of agent moves the thread to another chat, and its name a moment
// later: the plugin took it for one without a name.
#[test]
fn autotitle_knows_the_name_of_a_thread_that_moves_to_another_chat() {
    let world = World::new("");
    let session = world.session("text.jsonl");
    let model = Arc::new(FakeModel::default());
    let list = Arc::new(std::sync::Mutex::new(vec![SessionInfo {
        chat_id: Some("the chat before".into()),
        name: Some("Mine".into()),
        ..info("s", false, false, 1, 0)
    }]));
    let mut scripts = listed(&world, &model, &list);
    exchange(&mut scripts, &session, "go", "pong");
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    assert!(model.calls().is_empty());
}

#[test]
fn thinking_summary_model_asks_a_small_model_and_falls_back_to_the_visible_words() {
    let world = World::new("[thinking]\nsummary = 'model'\n");
    let session = world.session("text.jsonl");
    let model = Arc::new(FakeModel::default());
    let mut scripts = world.scripts_with_model(&model, &session);
    let thinking = |id: &str| Event::Thinking {
        id: id.into(),
        text: "The user wants a --shout flag on greet. First find argv.".into(),
        duration_ms: Some(7000),
    };
    let labels = |scripts: &mut Scripts| -> Vec<(String, String)> {
        scripts
            .take_output()
            .into_iter()
            .filter_map(|u| match u.piece {
                UiPiece::Label { target, text, .. } => Some((target, text)),
                _ => None,
            })
            .collect()
    };
    scripts.dispatch(&thinking("t1"), Some(&session));
    // One call at a time per chat: a block while one is out gets its
    // visible words at once.
    scripts.dispatch(&thinking("t2"), Some(&session));
    assert_eq!(
        labels(&mut scripts),
        [("t2".into(), "a --shout flag on greet".into())]
    );
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        (calls[0].1.model.as_str(), calls[0].1.max_tokens),
        ("haiku", 20)
    );
    assert!(calls[0].1.prompt.starts_with("In 2 to 6 lowercase words"));
    assert!(calls[0].1.prompt.ends_with("First find argv."));
    assert!(scripts.completed(calls[0].0, Ok("adding a shout flag.".into())));
    assert_eq!(
        labels(&mut scripts),
        [("t1".into(), "adding a shout flag".into())]
    );

    // Answered: the next block asks again; no answer, the visible words.
    scripts.dispatch(&thinking("t3"), Some(&session));
    assert_eq!(labels(&mut scripts), Vec::<(String, String)>::new());
    let calls = model.calls();
    assert_eq!(calls.len(), 2);
    assert!(scripts.completed(calls[1].0, Err("budget exceeded".into())));
    assert_eq!(
        labels(&mut scripts),
        [("t3".into(), "a --shout flag on greet".into())]
    );
}

#[test]
fn thinking_summary_model_cuts_long_text_on_a_character_boundary() {
    let world = World::new("[thinking]\nsummary = 'model'\n");
    let session = world.session("text.jsonl");
    let model = Arc::new(FakeModel::default());
    let mut scripts = world.scripts_with_model(&model, &session);
    // Byte 4000 is inside a character.
    let thinking = Event::Thinking {
        id: "t1".into(),
        text: format!("ab{}", "中".repeat(2000)),
        duration_ms: Some(7000),
    };
    scripts.dispatch(&thinking, Some(&session));
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    let calls = model.calls();
    assert_eq!(calls.len(), 1);
    assert!(
        !calls[0].1.prompt.contains('\u{FFFD}'),
        "{}",
        calls[0].1.prompt
    );
    assert!(calls[0].1.prompt.ends_with('中'), "{}", calls[0].1.prompt);
}

// Background sessions plugins started (h7.agents.start) are rows of the
// threads list, named by their plugin; it opens without a chat, and
// enter switches to the selected one.
#[test]
fn background_threads_are_rows_named_by_their_plugin_and_enter_switches_to_one() {
    let world = World::new("");
    let mut scripts = Scripts::load_with(Setup {
        bundled: bundled(),
        manifests: manifests(),
        core: Some(Arc::clone(&world.core)),
        sessions: Some(Arc::new(|| {
            let bg = |id: &str, name: &str, started_at, busy, waiting, ended| SessionInfo {
                session_id: id.into(),
                cwd: "c".into(),
                mode: "default".into(),
                busy,
                waiting,
                background: Some(h7_protocol::Background {
                    by: "dispatch".into(),
                    name: name.into(),
                    started_at,
                    action: Some("Bash cargo test".into()),
                    tools: 4,
                    ended,
                }),
                ..SessionInfo::default()
            };
            vec![
                SessionInfo {
                    session_id: "s1".into(),
                    cwd: "c".into(),
                    mode: "default".into(),
                    ..SessionInfo::default()
                },
                bg("s9", "dispatch #9 later", 2_000, false, true, false),
                bg("s3", "dispatch #3 fix resize", 1_000, true, false, false),
            ]
        })),
        ..Setup::default()
    });
    assert_eq!(scripts.take_output(), []);
    let size = Size {
        columns: 120,
        rows: 30,
    };
    assert!(scripts.key("ctrl+b", None, size));
    let output = scripts.take_output();
    assert_eq!(errors(&output), Vec::<String>::new());
    // Named by their plugin, with no `bN` label; the waiting one first
    // (it needs you), then the others by activity.
    let rows = list_rows(&output);
    assert_eq!(ids(&rows), ["t:s9", "t:s1", "t:s3"]);
    assert_eq!(rows[0].2, "dispatch #9 later · waiting on you");
    assert_eq!(rows[2].2, "dispatch #3 fix resize · thinking");
    assert_eq!(rows[1].2, "new chat · idle");
    let row = Some("t:s9".to_string());
    assert!(scripts.view_key_from(None, "threads", "enter", None, size, row));
    let output = scripts.take_output();
    assert!(
        output.iter().any(|u| u.piece
            == UiPiece::Action {
                name: h7_protocol::Action::OpenSession,
                arg: Some("s9".into()),
                session_id: None,
                back: None,
            }),
        "{output:?}"
    );
}

/// Every bundled plugin's manifest is read (none fails to parse), and a
/// manifest with settings gives the plugin its `h7.settings`.
#[test]
fn the_harness_reads_the_bundled_manifests() {
    let read = manifests();
    assert!(read.iter().any(|(name, _)| name == "motion"), "{read:?}");
    let speed = h7_manifest::parse(
        "schema = 2\nname = \"motion\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[settings.speed]\ntype = \"int\"\ndefault = 3\ntitle = \"Speed\"\n",
        "plugin.toml",
    )
    .unwrap();
    let world = World::new("[plugins.motion]\nspeed = 7\n");
    let mut scripts = Scripts::load_with(Setup {
        bundled: vec![(
            "motion.luau",
            "h7.command('speed', 'x', function(_, ctx) ctx.notify(tostring(h7.settings.speed)) end)",
        )],
        manifests: vec![("motion".into(), speed)],
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    assert_eq!(scripts.take_output(), []);
    assert!(scripts.run_command("speed", "", None));
    let out = scripts.take_output();
    assert!(
        out.iter()
            .any(|ui| matches!(&ui.piece, UiPiece::Notice { text, .. } if text == "7")),
        "{out:?}"
    );
}
