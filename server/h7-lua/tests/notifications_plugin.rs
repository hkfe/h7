//! The default `notifications` plugin (`plugin-registry/notifications`):
//! an OS notification when a thread needs you, finishes a long turn while
//! nobody looks at it, or fails. Notes go to a fake notifier, never the
//! screen.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use h7_core::Core;
use h7_lua::{ClientView, NotifyAccess, OsNote, Scripts, Setup, UiPiece};
use h7_protocol::{ClientKind, Platform, SessionInfo};
use serde_json::{Value, json};

/// Notes shown, which thread a window shows (none: no window), and
/// whether s1 waits on an approval.
#[derive(Default)]
struct World {
    shown: Mutex<Vec<OsNote>>,
    window_on: Mutex<Option<String>>,
    waiting: Mutex<bool>,
}

fn client(session: &str) -> ClientView {
    ClientView {
        conn: 1,
        kind: ClientKind::Qa,
        name: "tui".into(),
        version: "0".into(),
        label: None,
        platform: Platform {
            os: "linux".into(),
            arch: "x86_64".into(),
            runtime: None,
            terminal: None,
        },
        caps: Vec::new(),
        instance: "0123456789abcdef".into(),
        protocol: 7,
        session: Some(session.into()),
        window: true,
        since: 1,
    }
}

fn load(temp: &Path, world: &Arc<World>, config: &str) -> Scripts {
    let home = temp.join("h7");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("config.toml"), config).unwrap();
    let core = Core::new(home, temp.join("claude")).unwrap();
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/notifications/init.luau");
    let code: &'static str = Box::leak(fs::read_to_string(file).unwrap().into_boxed_str());
    let shower = Arc::clone(world);
    let watcher = Arc::clone(world);
    let threads = Arc::clone(world);
    let mut scripts = Scripts::load_with(Setup {
        bundled: vec![("notifications.luau", code)],
        core: Some(Arc::new(core)),
        notify: Some(NotifyAccess {
            allowed: Arc::new(|_: &h7_lua::PluginId| true),
            allow: Arc::new(|_: &h7_lua::PluginId| {}),
            show: Arc::new(move |_: &h7_lua::PluginId, note| {
                shower.shown.lock().unwrap().push(note);
                Ok(())
            }),
        }),
        clients: Some(std::rc::Rc::new(move || {
            (watcher.window_on.lock().unwrap().as_deref())
                .map(client)
                .into_iter()
                .collect()
        })),
        sessions: Some(Arc::new(move || {
            vec![
                SessionInfo {
                    session_id: "s1".into(),
                    title: "secret plan for the api".into(),
                    cwd: "/work/api".into(),
                    mode: "default".into(),
                    waiting: *threads.waiting.lock().unwrap(),
                    ..SessionInfo::default()
                },
                SessionInfo {
                    session_id: "s2".into(),
                    name: Some("docs pass".into()),
                    cwd: "/work/docs".into(),
                    mode: "default".into(),
                    ..SessionInfo::default()
                },
            ]
        })),
        ..Setup::default()
    });
    let errors: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert!(errors.is_empty(), "{errors:?}");
    scripts
}

fn send(scripts: &mut Scripts, session: &str, mut event: Value) {
    event["session_id"] = json!(session);
    scripts.dispatch(&event, None);
    let errors: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert!(errors.is_empty(), "{errors:?}");
}

const NOW: &str = "[plugins.notifications]\nneeds_you_after_s = 0\n";
const PREVIEWS: &str = "[plugins.notifications]\nneeds_you_after_s = 0\npreviews = true\n";

fn turn(ms: u64, is_error: bool) -> Value {
    json!({"kind": "turn_ended", "usage": {}, "cost_usd": 0.1, "duration_ms": ms,
           "context_used": 1, "context_window": 2, "is_error": is_error})
}

fn titles(world: &World) -> Vec<String> {
    (world.shown.lock().unwrap().iter())
        .map(|n| n.title.clone())
        .collect()
}

#[test]
fn a_long_turn_nobody_looks_at_is_announced_once() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    for (config, title, body) in [
        ("", "api finished", "Done after 31s"),
        (
            PREVIEWS,
            "secret plan for the api finished",
            "Done after 31s: All tests pass now.",
        ),
    ] {
        world.shown.lock().unwrap().clear();
        let mut scripts = load(temp.path(), &world, config);
        send(
            &mut scripts,
            "s1",
            json!({"kind": "user", "text": "fix it"}),
        );
        send(
            &mut scripts,
            "s1",
            json!({"kind": "text", "text": "All tests pass now.\nDetails follow."}),
        );
        send(&mut scripts, "s1", turn(31_000, false));
        let shown = world.shown.lock().unwrap().clone();
        assert_eq!(shown.len(), 1, "{shown:?}");
        // By default neither the chat's title (its first prompt) nor the
        // reply reaches the system.
        assert_eq!(shown[0].title, title);
        assert_eq!(shown[0].body, body);
        assert_eq!(shown[0].tag.as_deref(), Some("h7-s1"));
        assert_eq!(shown[0].urgency, "normal");
    }
}

#[test]
fn exactly_the_threshold_or_a_watched_thread_is_quiet() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let mut scripts = load(temp.path(), &world, "");
    send(&mut scripts, "s1", turn(30_000, false));
    assert!(titles(&world).is_empty());
    *world.window_on.lock().unwrap() = Some("s1".into());
    send(&mut scripts, "s1", turn(90_000, false));
    assert!(titles(&world).is_empty(), "a window shows s1");
    // A window on another thread does not see s2.
    send(&mut scripts, "s2", turn(90_000, false));
    assert_eq!(titles(&world), ["docs pass finished"]);
}

#[test]
fn an_approval_or_a_question_needs_you() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let mut scripts = load(temp.path(), &world, PREVIEWS);
    send(
        &mut scripts,
        "s1",
        json!({"kind": "approval_needed", "request_id": "r1", "tool": "Bash",
               "input": {"command": "cargo test --workspace"}}),
    );
    send(
        &mut scripts,
        "s2",
        json!({"kind": "question", "request_id": "q1",
               "questions": [{"question": "Which database?\nPick one.", "header": "DB",
                              "options": [], "multi_select": false}]}),
    );
    let shown = world.shown.lock().unwrap().clone();
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert_eq!(shown[0].title, "secret plan for the api needs you");
    assert_eq!(shown[0].body, "Allow Bash: cargo test --workspace?");
    assert_eq!(shown[0].urgency, "critical");
    assert_eq!(shown[1].title, "docs pass has a question");
    assert_eq!(shown[1].body, "Which database?");
}

#[test]
fn without_previews_a_note_says_what_happened_not_what_was_written() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let mut scripts = load(temp.path(), &world, NOW);
    send(
        &mut scripts,
        "s1",
        json!({"kind": "approval_needed", "request_id": "r1", "tool": "Bash",
               "input": {"command": "curl -H 'token: abc' https://x"}}),
    );
    send(
        &mut scripts,
        "s2",
        json!({"kind": "question", "request_id": "q1",
               "questions": [{"question": "Use the prod password?", "header": "DB",
                              "options": [], "multi_select": false}]}),
    );
    send(&mut scripts, "s1", json!({"kind": "user", "text": "go"}));
    send(
        &mut scripts,
        "s1",
        json!({"kind": "ended", "reason": "claude exited: stderr secret"}),
    );
    let shown = world.shown.lock().unwrap().clone();
    let notes: Vec<(&str, &str)> = (shown.iter())
        .map(|n| (n.title.as_str(), n.body.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            ("api needs you", "Allow Bash?"),
            ("docs pass has a question", "Claude asks you something"),
        ]
    );
    // The stop came within 10 s of the approval's note: it waits its gap.
    send(&mut scripts, "s2", json!({"kind": "user", "text": "go"}));
    send(
        &mut scripts,
        "s2",
        json!({"kind": "ended", "reason": "claude exited: stderr secret"}),
    );
    let last = world.shown.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.title, "docs pass has a question");
}

#[test]
fn an_approval_is_announced_only_if_it_still_waits_after_the_delay() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let config = "[plugins.notifications]\nneeds_you_after_s = 0.2\n";
    let mut scripts = load(temp.path(), &world, config);
    let approval = json!({"kind": "approval_needed", "request_id": "r1", "tool": "Edit",
                          "input": {}});
    // Answered in time: nothing.
    send(&mut scripts, "s1", approval.clone());
    std::thread::sleep(std::time::Duration::from_millis(300));
    scripts.run_timers();
    assert!(titles(&world).is_empty());
    // Still waiting: announced, even with a window on the thread.
    *world.window_on.lock().unwrap() = Some("s1".into());
    *world.waiting.lock().unwrap() = true;
    send(&mut scripts, "s1", approval);
    assert!(titles(&world).is_empty());
    std::thread::sleep(std::time::Duration::from_millis(300));
    scripts.run_timers();
    assert_eq!(titles(&world), ["api needs you"]);
}

#[test]
fn a_turn_without_a_duration_is_timed_from_its_start() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let config = "[plugins.notifications]\nfinished_after_s = 0.1\n";
    let mut scripts = load(temp.path(), &world, config);
    // Claude starts a turn of its own: no user message.
    send(
        &mut scripts,
        "s1",
        json!({"kind": "thinking", "text": "hm"}),
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    send(&mut scripts, "s1", turn(0, false));
    assert_eq!(titles(&world), ["api finished"]);
}

#[test]
fn a_failed_turn_is_an_error_not_a_finish() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    for (config, body) in [
        ("", "The turn ended with an error"),
        (PREVIEWS, "the turn ended early"),
    ] {
        world.shown.lock().unwrap().clear();
        let mut scripts = load(temp.path(), &world, config);
        send(
            &mut scripts,
            "s1",
            json!({"kind": "notice", "text": "the turn ended early", "level": "warn"}),
        );
        send(&mut scripts, "s1", turn(45_000, true));
        let shown = world.shown.lock().unwrap().clone();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(shown[0].title.ends_with(" failed"), "{shown:?}");
        assert_eq!(shown[0].body, body);
    }
}

#[test]
fn claude_stopping_mid_turn_is_an_error_but_a_close_is_not() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let mut scripts = load(temp.path(), &world, "");
    send(&mut scripts, "s1", json!({"kind": "user", "text": "go"}));
    send(
        &mut scripts,
        "s1",
        json!({"kind": "ended", "reason": "claude exited"}),
    );
    send(&mut scripts, "s2", json!({"kind": "user", "text": "go"}));
    send(
        &mut scripts,
        "s2",
        json!({"kind": "ended", "reason": "closed"}),
    );
    // Idle: nothing was under way.
    send(
        &mut scripts,
        "s2",
        json!({"kind": "ended", "reason": "claude exited"}),
    );
    assert_eq!(titles(&world), ["api stopped"]);
}

#[test]
fn notes_about_one_thread_are_ten_seconds_apart() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let mut scripts = load(temp.path(), &world, "");
    for _ in 0..3 {
        send(&mut scripts, "s1", turn(40_000, false));
    }
    send(&mut scripts, "s2", turn(40_000, false));
    assert_eq!(titles(&world), ["api finished", "docs pass finished"]);
}

#[test]
fn settings_turn_kinds_off_and_move_the_threshold() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let config = "[plugins.notifications]\nneeds_you = false\nneeds_you_after_s = 0\n\
                  finished_after_s = 60\nerrors = false\n";
    let mut scripts = load(temp.path(), &world, config);
    send(
        &mut scripts,
        "s1",
        json!({"kind": "approval_needed", "request_id": "r1", "tool": "Bash", "input": {}}),
    );
    send(&mut scripts, "s1", turn(45_000, true));
    send(&mut scripts, "s1", turn(59_000, false));
    assert!(titles(&world).is_empty());
    send(&mut scripts, "s1", turn(61_000, false));
    assert_eq!(titles(&world), ["api finished"]);
}

#[test]
fn when_looking_announces_a_watched_thread_too() {
    let temp = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    *world.window_on.lock().unwrap() = Some("s1".into());
    let config = "[plugins.notifications]\nwhen_looking = true\n";
    let mut scripts = load(temp.path(), &world, config);
    send(&mut scripts, "s1", turn(40_000, false));
    assert_eq!(titles(&world), ["api finished"]);
}

#[test]
fn quiet_hours_wrap_midnight() {
    // The plugin's module, through another script.
    let probe = r#"
local n = h7.require("notifications")
h7.command("probe", "Probe", function(_, ctx)
  local function q(spec, h, m) return tostring(n.quiet_at(spec, h * 60 + m)) end
  ctx.notify(table.concat({
    q("22:00-08:00", 23, 0), q("22:00-08:00", 7, 59), q("22:00-08:00", 8, 0),
    q("22:00-08:00", 12, 0), q("09:00-17:30", 17, 29), q("09:00-17:30", 17, 30),
    q("10:00-10:00", 10, 0), q("", 3, 0), q("25:00-08:00", 3, 0), q(5, 3, 0),
    tostring(utf8.len(n.cut(string.rep("界", 67), 10))),
    n.cut("abc", 3), n.cut("abcd", 3), n.cut("ok\255bad", 10),
  }, " "))
end)
"#;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    fs::create_dir_all(&home).unwrap();
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/notifications/init.luau");
    let code: &'static str = Box::leak(fs::read_to_string(file).unwrap().into_boxed_str());
    let mut scripts = Scripts::load_with(Setup {
        bundled: vec![("notifications.luau", code), ("probe.luau", probe)],
        core: Some(Arc::new(
            Core::new(home, temp.path().join("claude")).unwrap(),
        )),
        ..Setup::default()
    });
    let _ = scripts.take_output();
    assert!(scripts.run_command("probe", "", None));
    let said: Vec<String> = (scripts.take_output().into_iter())
        .filter_map(|u| match u.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        said,
        ["true true false false true false false false false false 10 abc ab… ok"]
    );
}
