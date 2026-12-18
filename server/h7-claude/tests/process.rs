//! `Claude` against the fake `claude`, which replays recorded output.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use h7_claude::{Approval, Claude, Event, Launch};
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

/// A chat folder holding the fixture for fake-claude to replay.
fn chat_dir(fixture: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fixture);
    std::fs::copy(source, dir.path().join("fake-claude.jsonl")).unwrap();
    dir
}

fn start(dir: &Path) -> (Claude, Receiver<Event>) {
    Claude::spawn(Launch::new(fake_claude(), dir)).expect("spawn")
}

/// Events until (and including) the first one `stop` accepts.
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

/// The stdin lines fake-claude logged (its argv line skipped), as JSON.
fn logged(dir: &Path) -> Vec<Value> {
    let log = std::fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
    log.lines()
        .skip(1)
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn logged_args(dir: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    serde_json::from_str(log.lines().next().unwrap()).unwrap()
}

#[test]
fn args_ask_for_stream_json_and_add_options() {
    let mut launch = Launch::new("claude", ".");
    assert_eq!(
        launch.args().join(" "),
        "-p --input-format stream-json --output-format stream-json --verbose \
         --include-partial-messages --permission-prompt-tool stdio"
    );
    launch.resume = Some("abc".into());
    launch.model = Some("haiku".into());
    launch.permission_mode = Some("plan".into());
    assert!(
        launch
            .args()
            .join(" ")
            .ends_with("--resume abc --model haiku --permission-mode plan")
    );
    launch.permission_mode = Some("bypassPermissions".into());
    assert!(
        launch
            .args()
            .join(" ")
            .ends_with("--permission-mode bypassPermissions --dangerously-skip-permissions")
    );
}

#[test]
fn an_untrusted_folder_loads_only_the_users_own_settings_and_no_mcp_servers() {
    let mut launch = Launch::new("claude", ".");
    assert!(!launch.args().contains(&"--setting-sources".to_string()));
    launch.project_settings = false;
    assert!(
        launch
            .args()
            .join(" ")
            .ends_with("--setting-sources user --strict-mcp-config")
    );
}

#[test]
fn a_text_turn_streams_events_and_writes_the_user_message() {
    let dir = chat_dir("text.jsonl");
    let (mut claude, events) = start(dir.path());
    claude.send("Reply with exactly: pong").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(matches!(seen[0], Event::Started { .. }));
    assert!(seen.contains(&Event::Text {
        text: "pong".into()
    }));
    claude.stop();
    let lines = logged(dir.path());
    assert_eq!(lines[0]["message"]["content"], "Reply with exactly: pong");
    assert_eq!(logged_args(dir.path())[0], "-p");
}

#[test]
fn an_approval_is_answered_with_the_input_it_asked_about() {
    let dir = chat_dir("approval_allow.jsonl");
    let (mut claude, events) = start(dir.path());
    claude.send("create a file").unwrap();
    let seen = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded {
        request_id, input, ..
    }) = seen.last()
    else {
        unreachable!()
    };
    claude.approve(request_id, input, Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    claude.stop();
    let reply = &logged(dir.path())[1]["response"];
    assert_eq!(reply["request_id"], request_id.as_str());
    assert_eq!(reply["response"]["behavior"], "allow");
    assert_eq!(reply["response"]["updatedInput"]["content"], "hi");
}

#[test]
fn a_denial_carries_its_reason() {
    let dir = chat_dir("approval_deny.jsonl");
    let (mut claude, events) = start(dir.path());
    claude.send("create a file").unwrap();
    let seen = until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    let Some(Event::ApprovalNeeded {
        request_id, input, ..
    }) = seen.last()
    else {
        unreachable!()
    };
    claude
        .approve(request_id, input, Approval::Deny("denied by user".into()))
        .unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(
        seen.iter()
            .any(|e| matches!(e, Event::ToolResult { is_error: true, .. }))
    );
    claude.stop();
    assert_eq!(
        logged(dir.path())[1]["response"]["response"]["message"],
        "denied by user"
    );
}

#[test]
fn a_question_is_answered_with_answers_in_the_input() {
    let dir = chat_dir("ask_user_question.jsonl");
    let (mut claude, events) = start(dir.path());
    claude.send("help me pick").unwrap();
    let seen = until(&events, |e| matches!(e, Event::Question { .. }));
    let Some(Event::Question {
        request_id, input, ..
    }) = seen.last()
    else {
        unreachable!()
    };
    let answers = BTreeMap::from([(
        "What should the project be?".to_string(),
        "A game".to_string(),
    )]);
    claude.answer(request_id, input, &answers).unwrap();
    claude.stop();
    let updated = &logged(dir.path())[1]["response"]["response"]["updatedInput"];
    assert_eq!(updated["answers"]["What should the project be?"], "A game");
}

#[test]
fn control_requests_get_ids_and_answers() {
    let dir = chat_dir("text.jsonl");
    let (mut claude, events) = start(dir.path());
    claude.set_model("haiku").unwrap();
    claude.set_mode("plan").unwrap();
    claude.interrupt().unwrap();
    let seen = until(&events, |e| matches!(e, Event::ModeChanged { .. }));
    assert!(seen.contains(&Event::ModelChanged {
        model: "haiku".into()
    }));
    claude.stop();
    let lines = logged(dir.path());
    assert_eq!(
        lines[0]["request"],
        json!({"subtype": "set_model", "model": "haiku"})
    );
    assert_eq!(lines[1]["request_id"], "h7-2");
    assert_eq!(lines[2]["request"]["subtype"], "interrupt");
}

#[test]
fn dropping_claude_leaves_the_launch_guard_with_the_reaper() {
    let dir = chat_dir("text.jsonl");
    std::fs::write(dir.path().join("fake-claude.linger"), "250").unwrap();
    let (guard, released) = std::sync::mpsc::channel::<()>();
    let mut launch = Launch::new(fake_claude(), dir.path());
    launch.hold = Some(Box::new(guard));
    let (mut claude, events) = Claude::spawn(launch).unwrap();
    claude.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    drop(claude);
    // Dropping the sender closes the channel. The CLI must already have
    // finished writing its chat by then.
    assert_eq!(
        released.recv_timeout(Duration::from_secs(10)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    assert_eq!(logged(dir.path()).last(), Some(&json!("exit")));
}

#[test]
fn the_process_exiting_ends_the_stream() {
    let dir = chat_dir("text.jsonl");
    std::fs::write(dir.path().join("fake-claude.exit"), "3").unwrap();
    let (mut claude, events) = start(dir.path());
    claude.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    claude.close();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(claude.send("again").is_err());
}

#[test]
fn a_claude_that_stops_reading_never_blocks_the_writer_and_is_stopped() {
    let dir = chat_dir("text.jsonl");
    std::fs::write(dir.path().join("fake-claude.stall"), "").unwrap();
    let (mut claude, events) = start(dir.path());
    // Far more than a pipe holds: each write only queues its line.
    let big = "x".repeat(1024 * 1024);
    let started = std::time::Instant::now();
    let mut failed = None;
    for _ in 0..=h7_claude::STDIN_QUEUE + 1 {
        if let Err(e) = claude.send(&big) {
            failed = Some(e);
            break;
        }
    }
    assert!(started.elapsed() < Duration::from_secs(5));
    let error = failed.expect("a full queue is an error");
    assert!(error.to_string().contains("stopped reading"), "{error}");
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(claude.send("again").is_err());
}

// A pipe holds only a few KiB: with small lines the queue fills long
// after `claude` stopped reading. A line left unread too long is enough.
#[test]
fn a_claude_that_leaves_a_line_unread_too_long_is_stopped() {
    let dir = chat_dir("text.jsonl");
    std::fs::write(dir.path().join("fake-claude.stall"), "").unwrap();
    let (mut claude, events) = start(dir.path());
    claude.set_stall_timeout(Duration::from_millis(500));
    // More than any pipe holds: the writer waits on it from now on.
    claude.send(&"x".repeat(1024 * 1024)).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let error = claude.send("hi").expect_err("a stalled claude is an error");
    assert!(error.to_string().contains("stopped reading"), "{error}");
    until(&events, |e| matches!(e, Event::Ended { .. }));
}

// h7.complete's call: the prompt on stdin, one JSON result, an error as
// an error, a time limit, and an answer cut to about max_tokens.
#[test]
fn a_one_off_completion_answers_fails_and_times_out() {
    use h7_claude::complete::{Completion, complete};
    let dir = tempfile::tempdir().unwrap();
    let ask = |max_tokens| Completion {
        model: "haiku".into(),
        prompt: "Name this chat.\nIn a few words.".into(),
        max_tokens,
    };
    let long = Duration::from_secs(20);
    assert_eq!(
        complete(&fake_claude(), dir.path(), &ask(30), long),
        Ok("Fake answer".into())
    );
    let log = std::fs::read_to_string(dir.path().join("fake-claude.log")).unwrap();
    assert!(
        log.contains(r#"{"prompt":"Name this chat.\nIn a few words."}"#),
        "{log}"
    );
    assert!(log.contains(r#""--tools","""#), "{log}");
    assert!(
        log.contains(r#""--settings","{\"disableAllHooks\":true}""#),
        "{log}"
    );
    // Cut to about four characters a token.
    assert_eq!(
        complete(&fake_claude(), dir.path(), &ask(1), long),
        Ok("Fake".into())
    );

    let control = dir.path().join("fake-claude.control.json");
    std::fs::write(&control, r#"{"complete_error":"budget exceeded"}"#).unwrap();
    assert_eq!(
        complete(&fake_claude(), dir.path(), &ask(30), long),
        Err("budget exceeded".into())
    );
    std::fs::write(&control, r#"{"complete_hang":5}"#).unwrap();
    assert_eq!(
        complete(&fake_claude(), dir.path(), &ask(30), Duration::from_secs(1)),
        Err("no answer in 1s".into())
    );
    let missing = dir.path().join("no-such-claude");
    let error = complete(&missing, dir.path(), &ask(30), long).unwrap_err();
    assert!(error.starts_with("could not start"), "{error}");
}

// The CLI waits for an answer to every control request; one H7 does not
// handle gets an error answer, so the turn goes on.
#[test]
fn a_control_request_h7_does_not_handle_is_answered_with_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let lines = [
        json!({"type":"system","subtype":"init","session_id":"s1","model":"m","permissionMode":"default"}),
        json!({"type":"control_request","request_id":"req-1",
               "request":{"subtype":"elicitation","mcp_server_name":"x","message":"Name?"}}),
        json!({"type":"result","subtype":"success","is_error":false,"result":"ok"}),
    ];
    let script: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.path().join("fake-claude.jsonl"), script).unwrap();
    let (mut claude, events) = start(dir.path());
    claude.send("hi").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(
        seen.iter()
            .any(|e| matches!(e, Event::Notice { text } if text.contains("elicitation"))),
        "{seen:?}"
    );
    claude.stop();
    let reply = &logged(dir.path())[1];
    assert_eq!(reply["type"], "control_response");
    assert_eq!(reply["response"]["subtype"], "error");
    assert_eq!(reply["response"]["request_id"], "req-1");
}
