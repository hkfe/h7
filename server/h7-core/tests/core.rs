//! The core API against the fake `claude` and fixture folders.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use h7_claude::ClaudeOnly;
use h7_core::queue::QueueError;
use h7_core::{Approval, Core, Event, Fate, Open, Phase, Scope, Sent};
use serde_json::{Value, json};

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

fn claude_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../h7-claude/tests/fixtures")
        .join(name)
}

struct World {
    temp: tempfile::TempDir,
    core: Core,
}

impl World {
    /// Temp H7 and Claude folders; config points at fake-claude.
    fn new() -> World {
        World::running(&fake_claude())
    }

    /// [`World::new`], with config pointing at `claude`.
    fn running(claude: &Path) -> World {
        let temp = tempfile::tempdir().unwrap();
        let h7 = temp.path().join("h7");
        fs::create_dir_all(&h7).unwrap();
        let config = format!("claude = {}\n", toml_string(claude));
        fs::write(h7.join("config.toml"), config).unwrap();
        let core = Core::new(h7, temp.path().join("claude"), Arc::new(ClaudeOnly)).unwrap();
        World { temp, core }
    }

    /// A chat folder where fake-claude will replay `fixture`.
    fn folder(&self, name: &str, fixture: &str) -> PathBuf {
        let dir = self.temp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::copy(claude_fixture(fixture), dir.join("fake-claude.jsonl")).unwrap();
        dir
    }

    /// A stored Claude chat `id` that ran in `dir`.
    fn stored_chat(&self, dir: &Path, id: &str) {
        let project = self
            .temp
            .path()
            .join("claude/projects")
            .join(h7_history_key(dir));
        fs::create_dir_all(&project).unwrap();
        let user = json!({"type": "user", "message": {"role": "user", "content": "earlier question"},
                          "cwd": dir, "sessionId": id});
        let reply = json!({"type": "assistant", "message": {"role": "assistant",
                           "content": [{"type": "text", "text": "earlier answer"}]}});
        fs::write(
            project.join(format!("{id}.jsonl")),
            format!("{user}\n{reply}\n"),
        )
        .unwrap();
    }
}

fn h7_history_key(dir: &Path) -> String {
    dir.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// `path` as a TOML string: a JSON string is one, escapes and all (a
/// path may hold a quote: O'Neil).
fn toml_string(path: &Path) -> String {
    serde_json::to_string(&path.to_string_lossy()).unwrap()
}

fn until(events: &Receiver<Event>, stop: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(10))
            .expect("event in time");
        let done = stop(&event);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

fn log_args(dir: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap()
        .lines()
        .filter(|l| l.starts_with('['))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn log_lines(dir: &Path) -> Vec<Value> {
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    let mut lines = log.lines().filter(|l| l.starts_with('{')).peekable();
    let _ = lines.next_if_eq(&h7_claude::initialize(&[]));
    lines.map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn a_new_chat_starts_claude_on_the_first_message() {
    let world = World::new();
    let dir = world.folder("new", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    assert!(!session.status().running);
    assert!(!dir.join("fake-claude.log").exists());
    let events = session.subscribe();
    session.send("Reply with exactly: pong").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(
        seen[0],
        Event::UserMessage {
            text: "Reply with exactly: pong".into(),
            send_id: None,
        }
    );
    assert!(matches!(seen[1], Event::Started { .. }));
    let status = session.status();
    assert_eq!(
        status.session_id.as_deref(),
        Some("4dc73d39-8383-4de2-9a29-ae27cf1d62c5")
    );
    assert_eq!(status.model.as_deref(), Some("claude-fable-5-2"));
    assert!(!status.busy);
    assert!(status.running);
    assert!(status.cost_usd > 0.0);
    assert!(!log_args(&dir)[0].contains(&"--resume".to_string()));
    assert_eq!(session.slash_commands(), ["example-command", "review"]);
}

#[test]
fn an_old_chat_keeps_the_time_of_each_line() {
    let world = World::new();
    let dir = world.folder("old", "resume.jsonl");
    world.stored_chat(&dir, "chat-1");
    // The question says when it was asked; the answer says nothing.
    let project = world
        .temp
        .path()
        .join("claude/projects")
        .join(h7_history_key(&dir));
    let file = project.join("chat-1.jsonl");
    let text = fs::read_to_string(&file).unwrap();
    let mut lines: Vec<Value> = (text.lines())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    lines[0]["timestamp"] = json!("2026-12-18T00:00:01.000Z");
    let lines: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    fs::write(&file, lines.join("\n") + "\n").unwrap();
    let session = world.core.open(Open::Chat("chat-1".into())).unwrap();
    let timed = session.history_timed();
    assert_eq!(timed.len(), 2);
    assert_eq!(timed[0].0, Some(1_797_552_001_000));
    assert_eq!(timed[1].0, None);
    assert_eq!(
        timed.iter().map(|(_, e)| e.clone()).collect::<Vec<_>>(),
        session.history()
    );
}

#[test]
fn an_old_chat_shows_its_history_and_resumes_in_its_folder() {
    let world = World::new();
    let dir = world.folder("old", "resume.jsonl");
    world.stored_chat(&dir, "chat-1");
    let session = world.core.open(Open::Chat("chat-1".into())).unwrap();
    assert_eq!(
        session.history(),
        vec![
            Event::UserMessage {
                text: "earlier question".into(),
                send_id: None,
            },
            Event::Text {
                text: "earlier answer".into()
            },
        ]
    );
    assert_eq!(session.status().cwd, dir);
    let events = session.subscribe();
    session.send("and now?").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let args = &log_args(&dir)[0];
    let at = args.iter().position(|a| a == "--resume").unwrap();
    assert_eq!(args[at + 1], "chat-1");
}

#[test]
fn approvals_are_answered_with_the_input_claude_asked_about() {
    let world = World::new();
    let dir = world.folder("approve", "approval_allow.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("create a file").unwrap();
    let seen = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded { request_id, .. }) = seen.last() else {
        unreachable!()
    };
    session.approve(request_id, Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let reply = &log_lines(&dir)[1]["response"]["response"];
    assert_eq!(reply["updatedInput"]["content"], "hi");
}

// An interrupt held for an approval goes after the answer: `claude` reads
// the answer first, so the approved tool may still run before the turn
// stops. Clients must not expect the turn to end before the tool's result.
#[test]
fn a_held_interrupt_goes_after_the_answer_and_the_tool_may_run() {
    let world = World::new();
    let dir = world.folder("held-interrupt", "approval_allow.jsonl");
    // Slow enough that the held interrupt goes before the tool's result.
    fs::write(
        dir.join("fake-claude.chaos.json"),
        r#"{"line_delay_ms":200}"#,
    )
    .unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    session.set_stop_timeout(Duration::from_secs(10));
    let events = session.subscribe();
    session.send("create a file").unwrap();
    let seen = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded { request_id, .. }) = seen.last() else {
        unreachable!()
    };
    session.interrupt().unwrap();
    session.approve(request_id, Approval::Allow).unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(
        seen.iter().any(|e| matches!(e, Event::ToolResult { .. })),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|e| matches!(e, Event::Ended { .. })));
    // `claude` reads the interrupt when it next reads stdin: after the turn.
    let is_interrupt =
        |l: &Value| l["type"] == "control_request" && l["request"]["subtype"] == "interrupt";
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let lines = loop {
        let lines = log_lines(&dir);
        if lines.iter().any(is_interrupt) {
            break lines;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the held interrupt goes"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let answer = lines
        .iter()
        .position(|l| l["type"] == "control_response")
        .expect("the answer");
    let interrupt = lines.iter().position(is_interrupt).unwrap();
    assert!(answer < interrupt, "{lines:?}");
    session.close();
}

#[test]
fn approving_the_plan_takes_the_session_out_of_plan_mode() {
    let world = World::new();
    let dir = world.folder("plan", "text.jsonl");
    let lines = [
        json!({"type": "system", "subtype": "init", "session_id": "plan-1", "cwd": "/w",
               "model": "m", "permissionMode": "plan", "tools": [], "mcp_servers": [],
               "slash_commands": []}),
        json!({"type": "control_request", "request_id": "p1",
               "request": {"subtype": "can_use_tool", "tool_name": "ExitPlanMode",
                           "input": {"plan": "edit a.txt"}, "permission_suggestions": []}}),
        json!({"type": "result", "subtype": "success", "is_error": false,
               "total_cost_usd": 0.0, "duration_ms": 1, "usage": {}}),
    ];
    let script: Vec<String> = lines.iter().map(Value::to_string).collect();
    fs::write(dir.join("fake-claude.jsonl"), script.join("\n")).unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("plan it").unwrap();
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    assert_eq!(session.status().mode, "plan");
    session.approve("p1", Approval::Allow).unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(seen.contains(&Event::ModeChanged {
        mode: "default".into()
    }));
    assert_eq!(session.status().mode, "default");
    let reply = &log_lines(&dir)[1]["response"]["response"];
    assert_eq!(reply["behavior"], "allow");
    assert_eq!(
        reply["updatedPermissions"],
        json!([{"type": "setMode", "mode": "default", "destination": "session"}])
    );
}

#[test]
fn questions_are_answered_with_answers() {
    let world = World::new();
    let dir = world.folder("ask", "ask_user_question.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("help me pick").unwrap();
    let seen = until(&events, |e| matches!(e, Event::Question { .. }));
    let Some(Event::Question { request_id, .. }) = seen.last() else {
        unreachable!()
    };
    let answers = BTreeMap::from([("What should the project be?".into(), "A game".into())]);
    session.answer(request_id, answers).unwrap();
    session.close();
    let reply = &log_lines(&dir)[1]["response"]["response"];
    assert_eq!(
        reply["updatedInput"]["answers"]["What should the project be?"],
        "A game"
    );
    assert!(reply["updatedInput"]["questions"].is_array());
}

#[test]
fn a_closed_session_closes_its_listeners() {
    let world = World::new();
    let dir = world.folder("close", "text.jsonl");
    let session = world.core.open(Open::New(dir)).unwrap();
    let updates = session.listen();
    let kept = session.clone();
    session.close();
    // A handle kept elsewhere does not hold the channel open: its reader
    // ends once it has read what was queued.
    loop {
        match updates.recv_timeout(Duration::from_secs(10)) {
            Ok(_) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(e) => panic!("the listener was not closed: {e}"),
        }
    }
    drop(kept);
}

#[test]
fn after_claude_exits_the_next_message_restarts_it_with_resume() {
    let world = World::new();
    let dir = world.folder("crash", "text.jsonl");
    fs::write(dir.join("fake-claude.exit"), "1").unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(!session.status().running);
    session.send("two").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let args = log_args(&dir);
    assert_eq!(args.len(), 2);
    assert!(args[1].contains(&"4dc73d39-8383-4de2-9a29-ae27cf1d62c5".to_string()));
}

// A message written to a `claude` that then died was reported as had: a
// retry with the same id was taken for a duplicate, and the message was
// lost. One queued behind it waits, its id with it (the queue is kept).
#[test]
fn a_turn_claude_cut_short_is_told_and_its_queue_keeps_its_ids() {
    let world = World::new();
    let dir = world.folder("cut", "text.jsonl");
    let chaos = json!({"pause_after_lines": 2, "exit_after_lines": 2});
    fs::write(dir.join("fake-claude.chaos.json"), chaos.to_string()).unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    assert_eq!(
        session
            .deliver("one", &[], Some("c1"), true, false)
            .unwrap(),
        Sent::Now
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !dir.join("fake-claude.reached").exists() {
        assert!(std::time::Instant::now() < deadline, "claude never paused");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        session
            .deliver("two", &[], Some("c2"), true, false)
            .unwrap(),
        Sent::Queued
    );
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    // No message's turn runs: a save now never keeps c1 as had.
    assert_eq!(session.snapshot().send, None);
    assert_eq!(session.take_fates(), [Fate::Cut("c1".into())]);
    let waiting = session.snapshot().queued;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].text, "two");
    assert_eq!(waiting[0].send_id.as_deref(), Some("c2"));
    session.close();
}

// The CLI counts each process's cost from 0: a chat's cost goes on
// across a relaunch.
#[test]
fn the_chat_cost_adds_up_across_claude_processes() {
    let world = World::new();
    let dir = world.folder("cost", "text.jsonl");
    fs::write(dir.join("fake-claude.exit"), "1").unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    let cost = |seen: Vec<Event>| match seen.last() {
        Some(Event::TurnEnded { cost_usd, .. }) => *cost_usd,
        other => panic!("{other:?}"),
    };
    session.send("one").unwrap();
    let first = cost(until(&events, |e| matches!(e, Event::TurnEnded { .. })));
    until(&events, |e| matches!(e, Event::Ended { .. }));
    session.send("two").unwrap();
    let second = cost(until(&events, |e| matches!(e, Event::TurnEnded { .. })));
    assert!(first > 0.0);
    assert!((second - 2.0 * first).abs() < 1e-9, "{first} then {second}");
    assert!((session.status().cost_usd - second).abs() < 1e-9);
}

#[test]
fn model_and_mode_chosen_before_the_first_message_go_on_the_command_line() {
    let world = World::new();
    let dir = world.folder("flags", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.set_model("haiku").unwrap();
    session.set_mode("plan").unwrap();
    assert_eq!(
        events.recv().unwrap(),
        Event::ModelChanged {
            model: "haiku".into()
        }
    );
    assert_eq!(
        events.recv().unwrap(),
        Event::ModeChanged {
            mode: "plan".into()
        }
    );
    session.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let args = log_args(&dir)[0].join(" ");
    assert!(
        args.contains("--model haiku --permission-mode plan"),
        "{args}"
    );
}

/// The arguments of `dir`'s first `claude`, after one message.
fn first_launch(world: &World, dir: &Path) -> String {
    let session = world.core.open(Open::New(dir.to_path_buf())).unwrap();
    let events = session.subscribe();
    session.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    session.close();
    log_args(dir)[0].join(" ")
}

#[test]
fn a_folders_own_claude_settings_and_mcp_servers_wait_for_the_user_to_trust_it() {
    let world = World::new();
    // A cloned repo whose `.claude` hooks would run at once under `-p`.
    let cloned = world.folder("cloned", "text.jsonl");
    fs::create_dir_all(cloned.join(".claude")).unwrap();
    fs::write(cloned.join(".claude").join("settings.json"), "{}").unwrap();
    assert!(world.core.brings_claude_config(&cloned));
    let args = first_launch(&world, &cloned);
    assert!(
        args.ends_with("--setting-sources user --strict-mcp-config"),
        "{args}"
    );

    // Its `.mcp.json` alone is enough.
    let mcp = world.folder("mcp", "text.jsonl");
    fs::write(mcp.join(".mcp.json"), "{}").unwrap();
    assert!(first_launch(&world, &mcp).contains("--strict-mcp-config"));

    // Trusted, it loads as the user's own folder would.
    let trusted = world.folder("trusted", "text.jsonl");
    fs::create_dir_all(trusted.join(".claude")).unwrap();
    fs::write(trusted.join(".claude").join("settings.json"), "{}").unwrap();
    world.core.trust_folder(&trusted).unwrap();
    assert!(!first_launch(&world, &trusted).contains("--setting-sources"));

    // A folder with no settings of its own is not restricted.
    let plain = world.folder("plain", "text.jsonl");
    assert!(!world.core.brings_claude_config(&plain));
    assert!(!first_launch(&world, &plain).contains("--setting-sources"));
}

/// The names go in one write; when it fails the list is right all the same,
/// and the next list does not try again.
#[cfg(unix)]
#[test]
fn a_name_given_in_claude_that_cannot_be_saved_is_tried_once() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new();
    let here = world.folder("here", "text.jsonl");
    for id in ["chat-a", "chat-b"] {
        world.stored_chat(&here, id);
        let project = world.temp.path().join("claude/projects");
        let file = (project.join(h7_history_key(&here))).join(format!("{id}.jsonl"));
        let mut text = fs::read_to_string(&file).unwrap();
        text.push_str("{\"type\":\"custom-title\",\"customTitle\":\"Given\"}\n");
        fs::write(&file, text).unwrap();
        (world
            .core
            .rename_chat_by(id, "Automatic", Some("autotitle")))
        .unwrap();
    }
    let home = world.temp.path().join("h7");
    let titles = |core: &Core| -> Vec<String> {
        let chats = core.list_chats(Scope::Here(here.clone()));
        chats.into_iter().map(|c| c.title).collect()
    };
    let automatic = || {
        let extras = world.core.chat_extras();
        extras.values().filter(|e| e.name.is_some()).count()
    };
    let allow = |mode| {
        fs::set_permissions(&home, fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(0o500);
    if fs::write(home.join("probe"), "").is_ok() {
        // Root writes anywhere.
        allow(0o700);
        return;
    }
    let shown = titles(&world.core);
    allow(0o700);
    assert_eq!(shown, ["Given", "Given"]);
    assert_eq!(titles(&world.core), ["Given", "Given"]);
    assert_eq!(automatic(), 2);
    // The next server's.
    let next = Core::new(home, world.temp.path().join("claude"), Arc::new(ClaudeOnly)).unwrap();
    assert_eq!(titles(&next), ["Given", "Given"]);
    assert_eq!(automatic(), 0);
}

#[test]
fn chats_can_be_named_and_pinned_in_h7() {
    let world = World::new();
    let here = world.folder("here", "text.jsonl");
    let other = world.folder("other", "text.jsonl");
    world.stored_chat(&here, "chat-here");
    world.stored_chat(&other, "chat-other");
    let ids = |scope| {
        world
            .core
            .list_chats(scope)
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(Scope::Here(here.clone())), ["chat-here"]);
    assert_eq!(ids(Scope::All(here.clone())), ["chat-here", "chat-other"]);
    world.core.pin_chat("chat-other", true).unwrap();
    world.core.rename_chat("chat-other", "Pinned one").unwrap();
    let chats = world.core.list_chats(Scope::All(here.clone()));
    assert_eq!(chats[0].id, "chat-other");
    assert_eq!(chats[0].title, "Pinned one");
}

// A name with a line break or an escape sequence was kept raw and broke
// the lists; a blank one showed a blank row.
#[test]
fn a_name_is_kept_as_one_clean_line_and_a_blank_one_removes_it() {
    let world = World::new();
    let here = world.folder("here", "text.jsonl");
    world.stored_chat(&here, "c");
    let kept = world
        .core
        .rename_chat("c", "  Release\n  prep \u{1b}[2J ")
        .unwrap();
    assert_eq!(kept.as_deref(), Some("Release prep [2J"));
    let (chat, extras) = world.core.chat("c").unwrap();
    assert_eq!(chat.title, "Release prep [2J");
    assert_eq!(extras.name.as_deref(), Some("Release prep [2J"));
    assert_eq!(world.core.rename_chat("c", " \t\n ").unwrap(), None);
    assert_eq!(world.core.chat("c").unwrap().1.name, None);
    assert_eq!(
        h7_core::clean_name(&"é".repeat(100))
            .unwrap()
            .chars()
            .count(),
        81
    );
}

// autotitle must know whether the user named a chat: a name a plugin gave
// is recorded with that plugin's name, any other rename clears it.
#[test]
fn rename_by_records_who() {
    let world = World::new();
    let here = world.folder("here", "text.jsonl");
    world.stored_chat(&here, "c");
    let kept = world.core.rename_chat_by("c", "Auto", Some("autotitle"));
    assert_eq!(kept.unwrap().as_deref(), Some("Auto"));
    let extras = world.core.chat("c").unwrap().1;
    assert_eq!(extras.name.as_deref(), Some("Auto"));
    assert_eq!(extras.named_by.as_deref(), Some("autotitle"));
    // A blank name removes the name, and who gave it with it.
    world.core.rename_chat_by("c", " ", Some("chats")).unwrap();
    assert_eq!(world.core.chat("c").unwrap().1.named_by, None);
}

#[test]
fn a_plain_rename_clears_named_by() {
    let world = World::new();
    let here = world.folder("here", "text.jsonl");
    world.stored_chat(&here, "c");
    world
        .core
        .rename_chat_by("c", "Auto", Some("autotitle"))
        .unwrap();
    world.core.rename_chat("c", "Mine").unwrap();
    let extras = world.core.chat("c").unwrap().1;
    assert_eq!(extras.name.as_deref(), Some("Mine"));
    assert_eq!(extras.named_by, None);
}

#[test]
fn move_chat_keeps_named_by() {
    let world = World::new();
    world
        .core
        .rename_chat_by("old", "Auto", Some("autotitle"))
        .unwrap();
    world.core.move_chat("old", "new").unwrap();
    let all = world.core.chat_extras();
    assert!(!all.contains_key("old"));
    assert_eq!(all["new"].name.as_deref(), Some("Auto"));
    assert_eq!(all["new"].named_by.as_deref(), Some("autotitle"));
}

#[test]
fn an_old_chat_whose_folder_is_gone_does_not_open_elsewhere() {
    let world = World::new();
    let dir = world.folder("renamed", "resume.jsonl");
    world.stored_chat(&dir, "chat-1");
    fs::remove_dir_all(&dir).unwrap();
    let Err(e) = world.core.open(Open::Chat("chat-1".into())) else {
        panic!("a chat whose folder is gone opened in another folder");
    };
    assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
    assert!(e.to_string().contains("is gone"), "{e}");
}

#[test]
fn opening_an_unknown_chat_is_an_error() {
    let world = World::new();
    assert!(world.core.open(Open::Chat("nope".into())).is_err());
}

/// The position of `flag` in `args`, and what follows it.
fn flag<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).map(String::as_str)
}

// Item 10: the CLI takes `--effort` only at launch. A new effort applies
// from the next message: `claude` restarts then with `--resume` (the same
// chat) and the new `--effort`, never in a turn.
#[test]
fn a_new_effort_restarts_claude_at_the_next_message_resuming_the_chat() {
    let world = World::new();
    let dir = world.folder("effort", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    assert_eq!(session.status().effort, None);
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let id = session.status().session_id.unwrap();

    session.set_effort("high").unwrap();
    assert_eq!(
        events.recv_timeout(Duration::from_secs(5)).unwrap(),
        Event::EffortChanged {
            effort: "high".into()
        }
    );
    assert_eq!(session.status().effort.as_deref(), Some("high"));
    // Nothing restarts until the next message.
    assert_eq!(log_args(&dir).len(), 1);
    assert!(session.status().running);

    session.send("two").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let args = log_args(&dir);
    assert_eq!(args.len(), 2, "{args:?}");
    assert_eq!(flag(&args[0], "--effort"), None);
    assert_eq!(flag(&args[1], "--effort"), Some("high"));
    assert_eq!(flag(&args[1], "--resume"), Some(id.as_str()));

    // The same effort again changes nothing; the next message goes to the
    // same process.
    session.set_effort("high").unwrap();
    session.send("three").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(log_args(&dir).len(), 2);
    // Only what the CLI takes.
    let wrong = session.set_effort("extreme").unwrap_err();
    assert!(wrong.to_string().contains("low, medium, high, xhigh, max"));
}

// Claude refuses `bypassPermissions` unless launched in it: chosen while
// `claude` runs, it applies from the next message, which restarts it with
// `--dangerously-skip-permissions`, resuming the chat.
#[test]
fn bypass_chosen_while_claude_runs_restarts_it_at_the_next_message() {
    let world = World::new();
    let dir = world.folder("bypass", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let id = session.status().session_id.unwrap();

    session.set_mode("bypassPermissions").unwrap();
    until(
        &events,
        |e| matches!(e, Event::ModeChanged { mode } if mode == "bypassPermissions"),
    );
    assert_eq!(session.status().mode, "bypassPermissions");
    // Not asked of the running `claude`, which would refuse it.
    let asked = log_lines(&dir);
    assert!(
        !asked
            .iter()
            .any(|l| l["request"]["subtype"] == "set_permission_mode"),
        "{asked:?}"
    );
    assert_eq!(log_args(&dir).len(), 1);

    session.send("two").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let args = log_args(&dir);
    assert_eq!(args.len(), 2, "{args:?}");
    assert_eq!(
        flag(&args[1], "--permission-mode"),
        Some("bypassPermissions")
    );
    assert!(
        args[1]
            .iter()
            .any(|a| a == "--dangerously-skip-permissions")
    );
    assert_eq!(flag(&args[1], "--resume"), Some(id.as_str()));
}

// `default` drops `--effort` again: the CLI picks, from the next message.
#[test]
fn the_default_effort_launches_without_the_flag() {
    let world = World::new();
    let dir = world.folder("default-effort", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    session.set_effort("high").unwrap();
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let id = session.status().session_id.unwrap();

    session.set_effort("default").unwrap();
    until(
        &events,
        |e| matches!(e, Event::EffortChanged { effort } if effort == "default"),
    );
    assert_eq!(session.status().effort, None);
    session.send("two").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let args = log_args(&dir);
    assert_eq!(args.len(), 2, "{args:?}");
    assert_eq!(flag(&args[0], "--effort"), Some("high"));
    assert_eq!(flag(&args[1], "--effort"), None);
    assert_eq!(flag(&args[1], "--resume"), Some(id.as_str()));
    // Already the default: nothing changes.
    session.set_effort("default").unwrap();
    assert!(session.status().running);
}

// Without `--permission-mode` Claude starts in its settings' `defaultMode`
// (acceptEdits, plan...). A mode chosen, `default` too, or one Claude
// reported, goes on every launch; a new chat nobody chose a mode for
// leaves Claude's own.
#[test]
fn a_chosen_default_mode_goes_on_every_launch() {
    let world = World::new();
    let dir = world.folder("mode", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(flag(&log_args(&dir)[0], "--permission-mode"), None);
    // A relaunch keeps the mode Claude ran in.
    session.set_effort("high").unwrap();
    session.send("two").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(
        flag(&log_args(&dir)[1], "--permission-mode"),
        Some("default")
    );

    let dir = world.folder("chosen", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.set_mode("default").unwrap();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(
        flag(&log_args(&dir)[0], "--permission-mode"),
        Some("default")
    );
}

// The old `claude` exits before the `--resume` one starts, even when it
// takes a moment: a chat never has two `claude`s writing it at once.
#[test]
fn a_new_effort_waits_for_the_old_claude_to_exit_before_the_new_one_starts() {
    let world = World::new();
    let dir = world.folder("linger", "text.jsonl");
    // Longer than a dropped `claude` gets (1 s): one retired for a new
    // effort is not killed while it writes its chat.
    fs::write(dir.join("fake-claude.linger"), "1600").unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    session.set_effort("high").unwrap();
    session.send("two").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    let order: Vec<&str> = log
        .lines()
        .filter_map(|l| {
            if l.starts_with('[') {
                Some("launch")
            } else if l == "\"exit\"" {
                Some("exit")
            } else {
                None
            }
        })
        .collect();
    assert_eq!(order, ["launch", "exit", "launch"], "{log}");
    // The old process's exit is not the session's: it still runs.
    assert!(session.status().running);
}

#[test]
fn a_new_effort_before_the_first_message_is_its_launch_and_config_sets_one() {
    let world = World::new();
    let dir = world.folder("first", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    session.set_effort("low").unwrap();
    let events = session.subscribe();
    session.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let args = log_args(&dir);
    assert_eq!(args.len(), 1);
    assert_eq!(flag(&args[0], "--effort"), Some("low"));

    let config = world.temp.path().join("h7/config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{text}effort = \"max\"\n")).unwrap();
    let core = Core::new(
        world.temp.path().join("h7"),
        world.temp.path().join("claude"),
        Arc::new(ClaudeOnly),
    )
    .unwrap();
    let dir = world.folder("configured", "text.jsonl");
    let session = core.open(Open::New(dir.clone())).unwrap();
    assert_eq!(session.status().effort.as_deref(), Some("max"));
    let events = session.subscribe();
    session.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(flag(&log_args(&dir)[0], "--effort"), Some("max"));
}

#[test]
fn close_stops_claude_for_every_handle_and_refuses_more_messages() {
    let world = World::new();
    let dir = world.folder("close", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    // A handle kept elsewhere, as a plugin's view keeps one.
    let kept = session.clone();
    let events = session.subscribe();
    session.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(kept.status().running);
    session.close();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(!kept.status().running);
    assert_eq!(kept.phase(), Phase::Closed);
    let refused = kept.send("again").unwrap_err();
    assert!(refused.to_string().contains("closed"), "{refused}");
    // One launch only: nothing started it again.
    assert_eq!(log_args(&dir).len(), 1);
}

// T4a-1: a new effort restarted `claude` while a background subagent still
// worked: it was killed, and its record stayed `running` for good. Now the
// effort waits for the agents, and the user is told.
#[test]
fn a_new_effort_waits_for_running_subagents_and_says_so() {
    let world = World::new();
    let dir = world.folder("agents", "subagents.jsonl");
    let lines: Vec<String> = fs::read_to_string(dir.join("fake-claude.jsonl"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    // Turn one starts a Task whose result never comes (it runs on in the
    // background); turn two only answers.
    let n = lines.len();
    let (init, task, done, result) = (&lines[0], &lines[3], &lines[n - 2], &lines[n - 1]);
    fs::write(
        dir.join("fake-claude.jsonl"),
        format!("{init}\n{task}\n{result}\n{done}\n{result}\n"),
    )
    .unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(
        (session.agents().iter()).any(|a| a.state == h7_core::AgentState::Running),
        "{:?}",
        session.agents()
    );
    session.set_effort("high").unwrap();
    session.send("two").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(
        seen.iter().any(
            |e| matches!(e, Event::Notice { text, .. } if text.contains("running agents finish"))
        ),
        "{seen:?}"
    );
    // Not restarted: the agent was not killed, and still runs.
    assert_eq!(log_args(&dir).len(), 1);
    assert!((session.agents().iter()).any(|a| a.state == h7_core::AgentState::Running));
    // Nor does it go to sleep under the agent.
    assert!(!session.transition().sleep());
}

#[test]
fn phase_follows_send_ask_answer_turn_end_sleep_wake_close() {
    let world = World::new();
    let dir = world.folder("phase", "approval_allow.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    assert_eq!(session.phase(), Phase::Idle);
    // No chat yet: nothing to resume, so it does not sleep.
    assert!(!session.transition().sleep());

    session.send("write it").unwrap();
    assert_eq!(session.phase(), Phase::Busy);
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded { request_id, .. }) = asked.last() else {
        unreachable!()
    };
    // Waiting wins over busy, and nothing sleeps under an open ask.
    assert_eq!(session.phase(), Phase::Waiting);
    assert!(session.snapshot().waiting());
    assert!(!session.transition().sleep());
    session.approve(request_id, Approval::Allow).unwrap();
    assert_eq!(session.phase(), Phase::Busy);
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(session.phase(), Phase::Idle);

    // Idle with a chat: it sleeps, and a wake reads its chat again.
    let chat = session.status().session_id.unwrap();
    world.stored_chat(&dir, &chat);
    assert!(session.transition().sleep());
    assert_eq!(session.phase(), Phase::Asleep);
    assert!(session.snapshot().asleep());
    assert!(session.history().is_empty());
    assert!(!session.transition().sleep(), "asleep already");
    assert!(session.transition().wake().unwrap());
    assert!(!session.transition().wake().unwrap(), "awake already");
    assert_eq!(session.phase(), Phase::Idle);
    assert!(!session.history().is_empty());

    // Asleep again, a message wakes it and resumes the chat.
    assert!(session.transition().sleep());
    session.send("more").unwrap();
    assert_ne!(session.phase(), Phase::Asleep);
    until(&events, |e| matches!(e, Event::Started { .. }));
    let launches = log_args(&dir);
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert_eq!(flag(&launches[1], "--resume"), Some(chat.as_str()));

    session.close();
    assert_eq!(session.phase(), Phase::Closed);
    assert!(!session.transition().sleep());
    assert!(!session.transition().wake().unwrap());
}

#[test]
fn sleep_waits_for_a_held_transition() {
    let world = World::new();
    let dir = world.folder("held", "text.jsonl");
    world.stored_chat(&dir, "held-chat");
    let session = world.core.dormant("held-chat", dir);
    assert_eq!(session.phase(), Phase::Asleep);
    let held = session.transition();
    assert!(held.wake().unwrap());
    let (slept, went) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let other = session.clone();
        scope.spawn(move || {
            let slept_now = other.transition().sleep();
            slept.send(slept_now).unwrap();
        });
        // The sleep waits while the transition is held.
        assert!(went.recv_timeout(Duration::from_millis(200)).is_err());
        assert_eq!(held.phase(), Phase::Idle);
        drop(held);
        assert!(went.recv_timeout(Duration::from_secs(10)).unwrap());
    });
    assert_eq!(session.phase(), Phase::Asleep);
}

#[test]
fn a_message_sent_mid_turn_waits_for_the_turn_and_busy_holds_until_it_is_answered() {
    let world = World::new();
    // Two turns that each ask for an approval, so each is still running
    // while the test looks.
    let dir = world.folder("queue", "approval_allow.jsonl");
    let turn = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    fs::write(dir.join("fake-claude.jsonl"), format!("{turn}\n{turn}")).unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    assert_eq!(
        session
            .deliver("create a file", &[], Some("t1"), true, false)
            .unwrap(),
        Sent::Now
    );
    assert_eq!(session.snapshot().send.as_deref(), Some("t1"));
    // On its way, and then written to claude's input.
    assert!(session.wait_written("t1", Duration::from_secs(10)));
    assert!(session.snapshot().written);
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded { request_id, .. }) = asked.last() else {
        unreachable!()
    };
    let queued = (session.deliver("also update the docs", &[], Some("t2"), true, false)).unwrap();
    assert_eq!(queued, Sent::Queued);
    assert!(session.take_fates().is_empty());
    // Held: claude got one message so far.
    let users = |dir: &Path| {
        (log_lines(dir).into_iter())
            .filter(|l| l["type"] == "user")
            .count()
    };
    assert_eq!(users(&dir), 1);
    session.approve(request_id, Approval::Allow).unwrap();
    let first = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(
        first.iter().all(
            |e| !matches!(e, Event::UserMessage { text, .. } if text == "also update the docs")
        ),
        "{first:?}"
    );
    // The first turn ended; the queued message's turn starts at once.
    let next = events.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        next,
        Event::UserMessage {
            text: "also update the docs".into(),
            send_id: Some("t2".into()),
        }
    );
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded { request_id, .. }) = asked.last() else {
        unreachable!()
    };
    assert!(session.status().busy, "the queued message's turn runs");
    // Its tag is told: a crash now cuts short its turn, not the first,
    // which was answered.
    assert_eq!(
        session.take_fates(),
        [Fate::Answered("t1".into()), Fate::Started("t2".into())]
    );
    assert_eq!(session.snapshot().send.as_deref(), Some("t2"));
    session.approve(request_id, Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(!session.status().busy);
    assert_eq!(session.phase(), Phase::Idle);
    assert_eq!(users(&dir), 2);
    session.close();
}

/// The user lines `claude` got in `dir`, in order.
fn sent_texts(dir: &Path) -> Vec<String> {
    (log_lines(dir).into_iter())
        .filter(|l| l["type"] == "user")
        .map(|l| match &l["message"]["content"] {
            Value::String(text) => text.clone(),
            blocks => (blocks.as_array().into_iter().flatten())
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join(""),
        })
        .collect()
}

/// The queue's texts and ids now.
fn queued(session: &h7_core::Session) -> Vec<(String, u64, String)> {
    (session.snapshot().queued.iter())
        .map(|i| (i.id.clone(), i.rev, i.text.clone()))
        .collect()
}

/// A folder whose fake `claude` answers `turns` turns, each asking for an
/// approval first (so each runs until the test allows it).
fn asking_folder(world: &World, name: &str, turns: usize) -> PathBuf {
    let dir = world.folder(name, "approval_allow.jsonl");
    let turn = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    fs::write(dir.join("fake-claude.jsonl"), vec![turn; turns].join("\n")).unwrap();
    dir
}

/// Allows the open approval in `asked`, and waits for the turn to end.
fn allow_and_end(session: &h7_core::Session, events: &Receiver<Event>, asked: &[Event]) {
    let Some(Event::ApprovalNeeded { request_id, .. }) = asked.last() else {
        unreachable!("{asked:?}")
    };
    session.approve(request_id, Approval::Allow).unwrap();
    until(events, |e| matches!(e, Event::TurnEnded { .. }));
}

// Owner rule: a queued message keeps its receipt id, and one withdrawn
// from the queue is told as such (its receipt `withdrawn`), never sent.
#[test]
fn a_queued_message_keeps_its_send_id_and_a_withdrawn_one_is_told() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_ids", 2);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    let sent = session.deliver("first", &[], Some("s1"), true, false);
    assert_eq!(sent.unwrap(), Sent::Now);
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let kept = session.deliver("kept", &[], Some("s2"), true, false);
    assert_eq!(kept.unwrap(), Sent::Queued);
    let gone = session.deliver("taken back", &[], Some("s3"), true, false);
    assert_eq!(gone.unwrap(), Sent::Queued);
    let ids = |session: &h7_core::Session| {
        (session.snapshot().queued.iter())
            .map(|i| (i.text.clone(), i.send_id.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&session),
        [
            ("kept".into(), Some("s2".into())),
            ("taken back".into(), Some("s3".into()))
        ]
    );
    let item = session.snapshot().queued[1].clone();
    session.withdraw_queued(&item.id, item.rev).unwrap();
    assert_eq!(session.take_fates(), [Fate::Withdrawn("s3".into())]);
    assert_eq!(ids(&session), [("kept".into(), Some("s2".into()))]);
    allow_and_end(&session, &events, &asked);
    let next = until(&events, |e| matches!(e, Event::UserMessage { .. }));
    assert_eq!(
        next.last(),
        Some(&Event::UserMessage {
            text: "kept".into(),
            send_id: Some("s2".into()),
        })
    );
    let fates = session.take_fates();
    assert!(fates.contains(&Fate::Started("s2".into())), "{fates:?}");
    assert!(!sent_texts(&dir).contains(&"taken back".to_string()));
    session.close();
}

#[test]
fn queued_messages_can_be_edited_and_withdrawn_before_they_go() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_edit", 2);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("create a file").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.send("first").unwrap();
    session.send("second").unwrap();
    assert_eq!(
        queued(&session),
        [
            ("q1".into(), 1, "first".into()),
            ("q2".into(), 1, "second".into())
        ]
    );
    let before = session.snapshot().version;
    session.edit_queued("q1", 1, "first, edited").unwrap();
    assert!(
        session.snapshot().version > before,
        "the hub sees the change"
    );
    // Another window's edit, made against the old rev, is refused.
    let stale = session.edit_queued("q1", 1, "other").unwrap_err();
    assert!(matches!(stale, QueueError::Changed(_)), "{stale}");
    session.withdraw_queued("q2", 1).unwrap();
    assert_eq!(queued(&session), [("q1".into(), 2, "first, edited".into())]);

    allow_and_end(&session, &events, &asked);
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    assert!(session.snapshot().queued.is_empty());
    allow_and_end(&session, &events, &asked);
    assert_eq!(sent_texts(&dir), ["create a file", "first, edited"]);
    assert_eq!(session.phase(), Phase::Idle);
    session.close();
}

#[test]
fn a_queued_message_moves_and_send_now_puts_it_first_while_a_turn_runs() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_move", 4);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    for text in ["a", "b", "c"] {
        session.send(text).unwrap();
    }
    session.move_queued("q1", 1, 2).unwrap();
    let order = |s: &h7_core::Session| -> Vec<String> {
        queued(s).into_iter().map(|(_, _, text)| text).collect()
    };
    assert_eq!(order(&session), ["b", "c", "a"]);
    // No steering here: "send now" goes first once the turn ends, and says so.
    session.send_queued_now("q3", 1).unwrap();
    assert_eq!(order(&session), ["c", "b", "a"]);
    let told = until(
        &events,
        |e| matches!(e, Event::Notice { text, .. } if text.contains("next")),
    );
    assert!(!told.is_empty());

    allow_and_end(&session, &events, &asked);
    for _ in 0..3 {
        let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
        allow_and_end(&session, &events, &asked);
    }
    assert_eq!(sent_texts(&dir), ["start", "c", "b", "a"]);
    session.close();
}

// The real CLI's steer recording (2.1.353), replayed. Steering stays off
// (`STEER_SINCE` is `None`: a steered line comes back as a turn of its own
// after a stop), so the steered line goes first in the queue, says so, and
// is sent when the recorded turn ends.
#[test]
fn the_recorded_steer_turn_replays_and_a_steer_waits_for_its_end() {
    let world = World::new();
    let dir = world.folder("steer_replay", "steer.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session
        .send("Use Bash once to run 'echo one > one.txt'. Then reply done.")
        .unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let line = "One more thing: end your reply with the word pineapple.";
    session.steer_with(line, &[]).unwrap();
    until(
        &events,
        |e| matches!(e, Event::Notice { text, .. } if text.starts_with("Queued first")),
    );
    assert_eq!(queued(&session)[0].2, line);
    allow_and_end(&session, &events, &asked);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while sent_texts(&dir).len() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        sent_texts(&dir),
        [
            "Use Bash once to run 'echo one > one.txt'. Then reply done.",
            line
        ]
    );
    session.close();
}

#[test]
fn a_kept_queue_comes_back_and_send_now_sends_it_while_idle() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_kept", 1);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let kept = vec![
        h7_core::QueuedItem {
            id: "q7".into(),
            rev: 2,
            text: "kept one".into(),
            images: Vec::new(),
            send_id: None,
        },
        h7_core::QueuedItem {
            id: "q9".into(),
            rev: 1,
            text: "kept two".into(),
            images: Vec::new(),
            send_id: None,
        },
    ];
    session.set_queue(kept, 0);
    assert_eq!(
        queued(&session),
        [
            ("q7".into(), 2, "kept one".into()),
            ("q9".into(), 1, "kept two".into())
        ]
    );
    // Idle: nothing is sent until asked.
    assert!(!dir.join("fake-claude.log").exists());
    let events = session.subscribe();
    session.send_queued_now("q9", 1).unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    assert!(asked.contains(&Event::UserMessage {
        text: "kept two".into(),
        send_id: None
    }));
    assert_eq!(queued(&session), [("q7".into(), 2, "kept one".into())]);
    session.withdraw_queued("q7", 2).unwrap();
    allow_and_end(&session, &events, &asked);
    assert_eq!(sent_texts(&dir), ["kept two"]);
    session.close();
}

// A queued message sent at a turn's end went to the running `claude`:
// an effort chosen during the turn was not applied to it.
#[test]
fn a_queued_message_restarts_claude_with_a_new_effort() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_effort", 2);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.send("next").unwrap();
    session.set_effort("high").unwrap();
    allow_and_end(&session, &events, &asked);
    let id = session.status().session_id.unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    assert!(
        asked.contains(&Event::UserMessage {
            text: "next".into(),
            send_id: None
        }),
        "{asked:?}"
    );
    let args = log_args(&dir);
    assert_eq!(args.len(), 2, "{args:?}");
    assert_eq!(flag(&args[0], "--effort"), None);
    assert_eq!(flag(&args[1], "--effort"), Some("high"));
    assert_eq!(flag(&args[1], "--resume"), Some(id.as_str()));
    allow_and_end(&session, &events, &asked);
    assert_eq!(sent_texts(&dir), ["start", "next"]);
    session.close();
}

// Esc while a queued message waited for `claude` to restart with a new
// effort: the stop was ignored (no `claude` ran), and the message went.
#[test]
fn esc_during_a_restart_for_a_new_effort_keeps_the_queued_message() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_esc_restart", 2);
    // The old `claude` takes a moment to exit: Esc comes meanwhile.
    fs::write(dir.join("fake-claude.linger"), "800").unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.send("next").unwrap();
    session.set_effort("high").unwrap();
    allow_and_end(&session, &events, &asked);
    until(
        &events,
        |e| matches!(e, Event::Notice { text, .. } if text.starts_with("Restarting")),
    );
    session.interrupt().unwrap();
    let told = until(
        &events,
        |e| matches!(e, Event::Notice { text, .. } if text.starts_with("Stopped")),
    );
    assert!(!told.is_empty());
    // Well past the old `claude`'s exit: nothing went.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(session.snapshot().queue_paused);
    assert_eq!(queued(&session), [("q1".into(), 1, "next".into())]);
    assert!(!session.status().busy);
    assert_eq!(sent_texts(&dir), ["start"]);
    assert_eq!(log_args(&dir).len(), 1);
    session.close();
}

/// One kept queued message, with no images.
fn kept_item(id: &str, text: &str) -> h7_core::QueuedItem {
    h7_core::QueuedItem {
        id: id.into(),
        rev: 1,
        text: text.into(),
        images: Vec::new(),
        send_id: None,
    }
}

// "Send now" of a message `claude` could not take was told "not found",
// as if it were gone, while it waited in the queue again.
#[test]
fn send_now_that_cannot_start_claude_says_so_and_keeps_the_message() {
    // In a folder of its own: nothing there by that name.
    let missing = tempfile::tempdir().unwrap();
    let world = World::running(&missing.path().join("no-such-claude.exe"));
    let dir = world.folder("queue_unsent", "approval_allow.jsonl");
    let session = world.core.open(Open::New(dir)).unwrap();
    session.set_queue(vec![kept_item("q3", "kept")], 0);
    let failed = session.send_queued_now("q3", 1).unwrap_err();
    assert!(matches!(failed, QueueError::Unsent(_)), "{failed}");
    assert_eq!(queued(&session), [("q3".into(), 1, "kept".into())]);
    session.close();
}

// "Send now" while idle let go of the queue before sending: a message
// from another window could start its turn in between, and the queued
// one went to the back with a new id.
#[test]
fn send_now_holds_the_session_from_the_check_to_the_send() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_hold", 1);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    session.set_queue(vec![kept_item("q1", "kept")], 0);
    let events = session.subscribe();
    std::thread::scope(|scope| {
        let held = session.transition();
        let sending = scope.spawn(|| session.send_queued_now("q1", 1));
        std::thread::sleep(Duration::from_millis(200));
        // Nothing is taken from the queue while another send holds it.
        assert_eq!(queued(&session), [("q1".into(), 1, "kept".into())]);
        drop(held);
        sending.join().unwrap().unwrap();
    });
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    assert!(session.snapshot().queued.is_empty());
    allow_and_end(&session, &events, &asked);
    assert_eq!(sent_texts(&dir), ["kept"]);
    session.close();
}

// The server kept the queue and then closed the session: a turn that
// ended in between sent the first message, which the next server
// queued and sent again.
#[test]
fn a_held_queue_sends_nothing_when_the_turn_ends() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_held", 2);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.send("next").unwrap();
    session.hold_queue();
    allow_and_end(&session, &events, &asked);
    assert_eq!(queued(&session), [("q1".into(), 1, "next".into())]);
    assert_eq!(sent_texts(&dir), ["start"]);
    session.close();
}

// Ids are kept with the number the next one gets: a drained queue
// starts after the ids it gave, not at q1 again.
#[test]
fn the_next_id_is_in_the_snapshot_and_restored() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_next", 2);
    let session = world.core.open(Open::New(dir)).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.send("next").unwrap();
    allow_and_end(&session, &events, &asked);
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    allow_and_end(&session, &events, &asked);
    let snapshot = session.snapshot();
    assert!(snapshot.queued.is_empty());
    assert_eq!(snapshot.queue_next, 2);
    session.close();

    let again = world
        .core
        .open(Open::New(world.temp.path().join("queue_next")))
        .unwrap();
    again.set_queue(Vec::<h7_core::QueuedItem>::new(), snapshot.queue_next);
    let events = again.subscribe();
    again.send("start").unwrap();
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    again.send("after the restart").unwrap();
    assert_eq!(
        queued(&again),
        [("q2".into(), 1, "after the restart".into())]
    );
    again.close();
}

// Claude exiting with messages queued cleared them: a queue kept across
// restarts, and a message "send now" had put back, were lost.
#[test]
fn claude_exiting_keeps_the_queue_paused() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_exit", 2);
    // Claude stops once it asks, when the test says so.
    let chaos = json!({"pause_after_lines": 3, "exit_after_lines": 3});
    fs::write(dir.join("fake-claude.chaos.json"), chaos.to_string()).unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.send("next").unwrap();
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    let told = until(
        &events,
        |e| matches!(e, Event::Notice { text, .. } if text.starts_with("Claude stopped")),
    );
    assert!(!told.is_empty());
    let snapshot = session.snapshot();
    assert!(snapshot.queue_paused);
    assert_eq!(queued(&session), [("q1".into(), 1, "next".into())]);
    assert_eq!(sent_texts(&dir), ["start"]);
    session.close();
}

// A kept queue went after the user's next message, without being asked
// for: the new message went first, then every kept one in turn.
#[test]
fn a_kept_queue_waits_while_a_new_message_goes() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_kept_new", 2);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    session.set_queue(vec![kept_item("q1", "kept")], 2);
    assert!(session.snapshot().queue_paused);
    let events = session.subscribe();
    session.send("new").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    allow_and_end(&session, &events, &asked);
    // The new message's turn ended: the kept one still waits.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(queued(&session), [("q1".into(), 1, "kept".into())]);
    assert_eq!(session.phase(), Phase::Idle);
    session.send_queued_now("q1", 1).unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    allow_and_end(&session, &events, &asked);
    assert_eq!(sent_texts(&dir), ["new", "kept"]);
    session.close();
}

// "Send now" took its message out of the queue while the stopping server
// kept the queue and closed the session: the message was lost.
#[test]
fn send_now_is_refused_once_the_queue_is_held() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_stop", 1);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    session.set_queue(vec![kept_item("q1", "kept")], 0);
    std::thread::scope(|scope| {
        let sending = session.transition();
        let holding = scope.spawn(|| session.hold_queue());
        std::thread::sleep(Duration::from_millis(100));
        // It waits for a send under way.
        assert!(!holding.is_finished());
        drop(sending);
        holding.join().unwrap();
    });
    let refused = session.send_queued_now("q1", 1).unwrap_err();
    assert!(matches!(refused, QueueError::Held), "{refused}");
    assert_eq!(queued(&session), [("q1".into(), 1, "kept".into())]);
    assert!(!dir.join("fake-claude.log").exists());
    session.close();
}

// Only "send now" and a turn's end looked at the hold: an edit, a
// withdrawal, a move or a new message queued after the server kept the
// queue was lost on restart.
#[test]
fn a_held_queue_takes_no_change() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_held_changes", 1);
    let session = world.core.open(Open::New(dir)).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.send("a").unwrap();
    session.send("b").unwrap();
    session.hold_queue();
    let held = |e: QueueError| assert!(matches!(e, QueueError::Held), "{e}");
    held(session.edit_queued("q1", 1, "edited").unwrap_err());
    held(session.withdraw_queued("q1", 1).unwrap_err());
    held(session.move_queued("q2", 1, 0).unwrap_err());
    let refused = session.send("c").unwrap_err();
    assert!(refused.to_string().contains("stopping"), "{refused}");
    assert_eq!(
        queued(&session),
        [("q1".into(), 1, "a".into()), ("q2".into(), 1, "b".into())]
    );
    session.close();
}

// A message sent during a turn, with a kept queue waiting, went behind
// the kept messages and waited with them: no window could send it.
#[test]
fn a_message_queued_behind_a_turn_goes_ahead_of_a_kept_queue() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_kept_busy", 2);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    session.set_queue(vec![kept_item("q1", "kept")], 2);
    let events = session.subscribe();
    session.send("new").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.send("also new").unwrap();
    assert_eq!(
        queued(&session),
        [
            ("q2".into(), 1, "also new".into()),
            ("q1".into(), 1, "kept".into())
        ]
    );
    allow_and_end(&session, &events, &asked);
    // Its turn starts when the first ends; the kept one still waits.
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    allow_and_end(&session, &events, &asked);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(sent_texts(&dir), ["new", "also new"]);
    assert_eq!(queued(&session), [("q1".into(), 1, "kept".into())]);
    assert!(session.snapshot().queue_paused);
    assert_eq!(session.phase(), Phase::Idle);
    session.close();
}

// A message too large for a window to read back whole was queued all
// the same.
#[test]
fn a_message_too_large_to_read_back_is_not_queued() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_large", 1);
    let session = world.core.open(Open::New(dir)).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let image = h7_core::Image {
        media_type: "image/png".into(),
        data: "A".repeat(h7_core::queue::MAX_ITEM),
    };
    let refused = session.send_with("look", &[image]).unwrap_err();
    assert_eq!(
        refused.kind(),
        std::io::ErrorKind::FileTooLarge,
        "{refused}"
    );
    assert!(queued(&session).is_empty());
    session.close();
}

#[test]
fn a_full_queue_refuses_another_message() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_full", 1);
    let session = world.core.open(Open::New(dir)).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    for n in 0..h7_core::queue::MAX_QUEUED {
        session.send(&format!("m{n}")).unwrap();
    }
    let full = session.send("one more").unwrap_err();
    assert!(full.to_string().contains("wait already"), "{full}");
    assert_eq!(queued(&session).len(), h7_core::queue::MAX_QUEUED);
    session.close();
}

// Esc means stop: with messages queued, the stopped turn's end sent the
// next one at once, so Claude went on working.
#[test]
fn esc_with_queued_messages_sends_nothing() {
    let world = World::new();
    let dir = asking_folder(&world, "queue_esc", 2);
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.send("start").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.send("next").unwrap();
    session.interrupt().unwrap();
    let told = until(
        &events,
        |e| matches!(e, Event::Notice { text, .. } if text.starts_with("Stopped")),
    );
    assert!(!told.is_empty());
    allow_and_end(&session, &events, &asked);
    let snapshot = session.snapshot();
    assert!(snapshot.queue_paused);
    assert_eq!(queued(&session), [("q1".into(), 1, "next".into())]);
    assert!(!session.status().busy);
    assert_eq!(sent_texts(&dir), ["start"]);
    // Nothing goes later either, until the user says so.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(sent_texts(&dir), ["start"]);
    session.close();
}

// A `claude` that ignores an interrupt: it reads nothing more after its
// first answer line (fake-claude's pause), so the turn never ends.
#[test]
fn a_claude_that_ignores_an_interrupt_is_stopped_and_the_next_message_resumes() {
    let world = World::new();
    let dir = world.folder("ignores-interrupt", "text.jsonl");
    fs::write(
        dir.join("fake-claude.chaos.json"),
        r#"{"pause_after_lines":2}"#,
    )
    .unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    session.set_stop_timeout(Duration::from_millis(300));
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::Text { .. }));
    // The next launch answers normally.
    fs::remove_file(dir.join("fake-claude.chaos.json")).unwrap();
    session.interrupt().unwrap();
    let seen = until(&events, |e| matches!(e, Event::Ended { .. }));
    let Some(Event::Ended { reason }) = seen.last() else {
        unreachable!()
    };
    assert!(reason.contains("interrupt"), "{reason}");
    assert!(seen.iter().all(|e| !matches!(e, Event::TurnEnded { .. })));
    let status = session.status();
    assert!(!status.busy && !status.running, "{status:?}");
    session.send("two").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let args = log_args(&dir);
    assert_eq!(args.len(), 2);
    assert_eq!(
        flag(&args[1], "--resume"),
        Some("4dc73d39-8383-4de2-9a29-ae27cf1d62c5")
    );
    // The paused process is gone: alive, it would take `fake-claude.go`
    // within 10 ms and carry on.
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(dir.join("fake-claude.go").exists());
    assert!(dir.join("fake-claude.reached").exists());
    session.close();
}

fn chip(title: &str, body: &str, sticky: bool) -> h7_core::NewChip {
    h7_core::NewChip {
        plugin: "git".into(),
        title: title.into(),
        body: body.into(),
        kind: h7_core::ChipKind::Log,
        sticky,
    }
}

/// What the listener heard about chips, until none comes for a moment.
fn chip_changes(updates: &Receiver<h7_core::Update>) -> Vec<h7_core::ChipChange> {
    let mut changes = Vec::new();
    while let Ok(update) = updates.recv_timeout(Duration::from_millis(200)) {
        if let h7_core::Update::Chips { change, .. } = update {
            changes.push(change);
        }
    }
    changes
}

#[test]
fn chips_go_with_the_next_message_and_only_sticky_ones_stay() {
    let world = World::new();
    let dir = world.folder("chips", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let updates = session.listen();
    let events = session.subscribe();
    let failing = session
        .attach_chip(chip("PR #212 · 2 failing checks", "error: tail", false))
        .unwrap();
    let pinned = session.attach_chip(chip("branch", "main", true)).unwrap();
    assert_eq!(session.chips().len(), 2);

    session.send("fix them").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let Event::UserMessage { text, .. } = &seen[0] else {
        panic!("{seen:?}")
    };
    let (sources, typed) = h7_core::chips::split_context(text);
    assert_eq!(sources, ["git: PR #212 · 2 failing checks", "git: branch"]);
    assert_eq!(typed, "fix them");
    // Claude got the same text.
    let wrote = log_lines(&dir);
    assert_eq!(wrote[0]["message"]["content"], json!(text));

    let left: Vec<u64> = session.chips().iter().map(|c| c.id).collect();
    assert_eq!(left, [pinned]);
    assert_eq!(
        chip_changes(&updates),
        [
            h7_core::ChipChange::Attached(failing),
            h7_core::ChipChange::Attached(pinned),
            h7_core::ChipChange::Sent(vec![failing, pinned]),
        ]
    );
}

#[test]
fn a_chip_the_user_removes_is_dismissed_and_not_sent() {
    let world = World::new();
    let dir = world.folder("dismiss", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let updates = session.listen();
    let id = session.attach_chip(chip("log", "x", false)).unwrap();
    assert!(session.dismiss_chip(id));
    assert!(!session.dismiss_chip(id), "gone already");
    let other = session.attach_chip(chip("other", "y", false)).unwrap();
    assert!(session.remove_chip(other));
    assert_eq!(
        chip_changes(&updates),
        [
            h7_core::ChipChange::Attached(id),
            h7_core::ChipChange::Dismissed(id),
            h7_core::ChipChange::Attached(other),
            h7_core::ChipChange::Removed(other),
        ]
    );
    let events = session.subscribe();
    session.send("plain").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(
        seen[0],
        Event::UserMessage {
            text: "plain".into(),
            send_id: None,
        }
    );
}

#[test]
fn a_stopped_plugin_s_chips_go_sticky_ones_too() {
    let world = World::new();
    let dir = world.folder("stopped", "text.jsonl");
    let session = world.core.open(Open::New(dir)).unwrap();
    let updates = session.listen();
    let log = session.attach_chip(chip("log", "x", false)).unwrap();
    let pinned = session.attach_chip(chip("branch", "main", true)).unwrap();
    let mut other = chip("limit", "96", true);
    other.plugin = "usage".into();
    let kept = session.attach_chip(other).unwrap();
    assert_eq!(session.remove_chips_of("git"), 2);
    assert_eq!(session.remove_chips_of("git"), 0, "gone already");
    let left: Vec<u64> = session.chips().iter().map(|c| c.id).collect();
    assert_eq!(left, [kept]);
    assert_eq!(
        chip_changes(&updates),
        [
            h7_core::ChipChange::Attached(log),
            h7_core::ChipChange::Attached(pinned),
            h7_core::ChipChange::Attached(kept),
            h7_core::ChipChange::Removed(log),
            h7_core::ChipChange::Removed(pinned),
        ]
    );
}

#[test]
fn a_slash_command_goes_as_it_is_and_leaves_the_chips() {
    let world = World::new();
    let dir = world.folder("slash", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let updates = session.listen();
    let events = session.subscribe();
    let id = session.attach_chip(chip("log", "x", false)).unwrap();
    session.send("/compact").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(
        seen[0],
        Event::UserMessage {
            text: "/compact".into(),
            send_id: None,
        }
    );
    assert_eq!(log_lines(&dir)[0]["message"]["content"], json!("/compact"));
    let left: Vec<u64> = session.chips().iter().map(|c| c.id).collect();
    assert_eq!(left, [id], "the chip waits for the next message");
    assert_eq!(chip_changes(&updates), [h7_core::ChipChange::Attached(id)]);
}

#[test]
fn a_sent_text_that_starts_with_a_block_is_not_read_as_a_chip() {
    let world = World::new();
    let dir = world.folder("own-block", "text.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let events = session.subscribe();
    session.attach_chip(chip("log", "x", false)).unwrap();
    // A plugin's text: it takes no chips, and its block is its own.
    let text = "<context source=\"fake: chip\">\nhidden\n</context>\n\nask";
    session.send_without_chips(text, &[]).unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let Event::UserMessage { text: sent, .. } = &seen[0] else {
        panic!("{seen:?}")
    };
    let (sources, rest) = h7_core::chips::split_context(sent);
    assert!(sources.is_empty(), "{sent}");
    assert_eq!(rest, format!("&lt;{}", &text[1..]));
    assert_eq!(session.chips().len(), 1, "the chip waits");
}

#[test]
fn a_queued_message_takes_the_chips_only_when_claude_gets_it() {
    let world = World::new();
    // Two turns that each ask for an approval, so each still runs while
    // the test looks.
    let dir = world.folder("queued-chips", "approval_allow.jsonl");
    let turn = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    fs::write(dir.join("fake-claude.jsonl"), format!("{turn}\n{turn}")).unwrap();
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let updates = session.listen();
    let events = session.subscribe();
    session.send("create a file").unwrap();
    let asked = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded { request_id, .. }) = asked.last() else {
        unreachable!()
    };
    let id = session.attach_chip(chip("log", "x", false)).unwrap();
    session.send("also update the docs").unwrap();
    // Queued: the chip is still there, and its plugin heard nothing.
    assert_eq!(session.chips().len(), 1);
    assert_eq!(chip_changes(&updates), [h7_core::ChipChange::Attached(id)]);
    session.approve(request_id, Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let next = events.recv_timeout(Duration::from_secs(10)).unwrap();
    let Event::UserMessage { text, .. } = &next else {
        panic!("{next:?}")
    };
    let (sources, typed) = h7_core::chips::split_context(text);
    assert_eq!(sources, ["git: log"]);
    assert_eq!(typed, "also update the docs");
    assert!(session.chips().is_empty());
    assert_eq!(
        chip_changes(&updates),
        [h7_core::ChipChange::Sent(vec![id])]
    );
    session.close();
}

#[test]
fn a_dropped_queued_message_leaves_the_chips() {
    let world = World::new();
    let dir = world.folder("dropped-chips", "approval_allow.jsonl");
    let session = world.core.open(Open::New(dir.clone())).unwrap();
    let updates = session.listen();
    let events = session.subscribe();
    session.send("create a file").unwrap();
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let id = session.attach_chip(chip("log", "x", false)).unwrap();
    session.send("also update the docs").unwrap();
    session.close();
    let left: Vec<u64> = session.chips().iter().map(|c| c.id).collect();
    assert_eq!(left, [id]);
    assert_eq!(chip_changes(&updates), [h7_core::ChipChange::Attached(id)]);
}

#[test]
fn a_thread_holds_eight_chips_of_at_most_64_kib() {
    let world = World::new();
    let dir = world.folder("full", "text.jsonl");
    let session = world.core.open(Open::New(dir)).unwrap();
    let big = "x".repeat(h7_core::chips::MAX_BODY + 1);
    let refused = session.attach_chip(chip("big", &big, false)).unwrap_err();
    assert_eq!(refused, h7_core::ChipError::TooLarge);
    assert_eq!(refused.code(), "h7/prompt_full");
    let blank = session.attach_chip(chip(" \n", "x", false)).unwrap_err();
    assert_eq!(blank, h7_core::ChipError::NoTitle);
    for n in 0..h7_core::chips::MAX_CHIPS {
        session
            .attach_chip(chip(&format!("c{n}"), "x", false))
            .unwrap();
    }
    let full = session.attach_chip(chip("one more", "x", false));
    assert_eq!(full, Err(h7_core::ChipError::Full));
    session.close();
    let closed = session.attach_chip(chip("late", "x", false));
    assert_eq!(closed, Err(h7_core::ChipError::Closed));
}

#[test]
fn backends_claude_program_runs_every_claude_session() {
    let world = World::new();
    let h7 = world.core.h7_home().to_path_buf();
    let missing = world.temp.path().join("no-such-claude");
    fs::write(
        h7.join("config.toml"),
        format!(
            "claude = {}\n[backends.claude]\nprogram = {}\n",
            toml_string(&missing),
            toml_string(&fake_claude())
        ),
    )
    .unwrap();
    let core = Core::new(h7, world.temp.path().join("claude"), Arc::new(ClaudeOnly)).unwrap();
    assert_eq!(core.claude_program(), fake_claude());
    let new = world.folder("new", "text.jsonl");
    let old = world.folder("old", "resume.jsonl");
    world.stored_chat(&old, "chat-1");
    let sessions = [
        ("new thread", core.new_thread(new.clone(), None).unwrap()),
        ("open new", core.open(Open::New(new.clone())).unwrap()),
        ("open chat", core.open(Open::Chat("chat-1".into())).unwrap()),
        ("dormant", core.dormant("chat-1", old.clone())),
        (
            "restored",
            core.restore_thread("claude", "chat-1", old.clone())
                .unwrap(),
        ),
        (
            "fork",
            core.fork("chat-1", None, core.claude_program()).unwrap(),
        ),
    ];
    for (what, session) in sessions {
        let events = session.subscribe();
        session
            .send("hello")
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        until(&events, |e| matches!(e, Event::TurnEnded { .. }));
        session.close();
    }
}
