//! Whether a Claude session resumed the chat it was asked for: a launch
//! with `--resume` that opens its chat did; one whose chat is gone is
//! launched once more as a new chat, which did not. The working resume is
//! the recorded `resume.jsonl`; the missing chat's words are the CLI's
//! (`No conversation found with session ID: <id>`), on stderr or in a
//! failed `result`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_claude::{ClaudeBackend, ClaudeDriver};
use h7_backend_contract::{Backend, BackendEvent, EventBody, codes};
use h7_backend_runtime::{CliDriver, Input, RpcOutbox, SessionStart};
use serde_json::{Value, json};

const RESUME: &str = include_str!("../fixtures/resume.jsonl");
const TEXT: &str = include_str!("../fixtures/text.jsonl");
/// The chat `resume.jsonl` goes on in.
const RECORDED: &str = "00000000-0000-0000-0000-000000000000";

fn driver(start: &SessionStart) -> ClaudeDriver {
    ClaudeDriver::new(ClaudeBackend::new().unwrap().manifest(), start).unwrap()
}

fn resuming(id: &str) -> SessionStart {
    let mut start = SessionStart::new("claude", "/w");
    start.resume = Some(id.into());
    start
}

fn feed(d: &mut ClaudeDriver, stream: &str) -> Vec<BackendEvent> {
    let mut events = d.feed(stream.as_bytes());
    events.extend(d.finish());
    events
}

fn resumed(events: &[BackendEvent]) -> Option<Option<bool>> {
    events.iter().find_map(|e| match &e.body {
        EventBody::Started { resumed, .. } => Some(*resumed),
        _ => None,
    })
}

fn lost(id: &str) -> String {
    format!("No conversation found with session ID: {id}")
}

/// The failed `result` of a launch whose chat is gone.
fn lost_result(id: &str) -> String {
    let line = json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
                      "errors": [lost(id)]});
    format!("{line}\n")
}

fn user(d: &mut ClaudeDriver, text: &str) -> String {
    let input = Input::User {
        text: text.into(),
        images: vec![],
    };
    let mut lines = d.input(input, &mut RpcOutbox::new(false)).unwrap().lines;
    assert_eq!(lines.len(), 1);
    lines.remove(0)
}

#[test]
fn a_chat_that_opens_is_resumed() {
    let mut d = driver(&resuming(RECORDED));
    assert_eq!(resumed(&feed(&mut d, RESUME)), Some(Some(true)));
    assert!(!d.relaunch_due());
    // A fork holds the chat it came from.
    let mut start = resuming(RECORDED);
    start.fork = true;
    let mut d = driver(&start);
    assert_eq!(resumed(&feed(&mut d, TEXT)), Some(Some(true)));
}

#[test]
fn a_new_chat_asked_for_none_says_nothing() {
    let mut d = driver(&SessionStart::new("claude", "/w"));
    assert_eq!(resumed(&feed(&mut d, TEXT)), Some(None));
    assert!(d.fallback().is_none(), "nothing to fall back from");
}

#[test]
fn a_lost_chat_in_the_stream_drops_its_turn_and_asks_for_a_new_chat() {
    let mut d = driver(&resuming("gone"));
    let events = feed(&mut d, &lost_result("gone"));
    match events.as_slice() {
        [e] => assert!(
            matches!(&e.body, EventBody::Notice { code: Some(code), .. } if code == codes::SESSION_NOT_FOUND),
            "{events:?}"
        ),
        other => panic!("only the warning, no failed turn: {other:?}"),
    }
    assert!(d.relaunch_due());
    // Said once, though stderr says it too.
    assert!(d.exited(&lost("gone")).is_empty());
}

#[test]
fn a_lost_chat_on_stderr_asks_for_a_new_chat() {
    let mut d = driver(&resuming("gone"));
    assert!(feed(&mut d, "").is_empty());
    let said = d.exited(&format!("a warning\n{}\n", lost("gone")));
    assert!(
        matches!(said.as_slice(), [e] if matches!(&e.body, EventBody::Notice { code: Some(code), .. } if code == codes::SESSION_NOT_FOUND)),
        "{said:?}"
    );
    assert!(d.relaunch_due());
    // Any other failure keeps the chat.
    let mut d = driver(&resuming("gone"));
    assert!(d.exited("Invalid API key. Please run /login").is_empty());
    assert!(!d.relaunch_due());
}

#[test]
fn the_new_chat_launches_without_resume_gets_the_message_again_and_is_not_resumed() {
    let mut start = resuming("gone");
    start.fork = true;
    start.model = Some("opus".into());
    let mut d = driver(&start);
    let fallback = d.fallback().expect("a launch with --resume has a fallback");
    assert!(fallback.args.contains(&"--model".to_owned()));
    assert!(
        !(fallback.args.iter()).any(|a| a == "--resume" || a == "--fork-session"),
        "{:?}",
        fallback.args
    );
    // The message went to the launch whose chat is gone.
    let message = user(&mut d, "hello");
    feed(&mut d, &lost_result("gone"));
    d.relaunched();
    assert!(!d.relaunch_due());
    assert!(!d.args().contains(&"--resume".to_owned()));
    let hello = d.hello(&mut RpcOutbox::new(false));
    let first: Value = serde_json::from_str(&hello[0]).unwrap();
    assert_eq!(first["type"], "control_request", "initialize first");
    assert_eq!(&hello[1..], [message], "then the message again");
    assert_eq!(resumed(&feed(&mut d, TEXT)), Some(Some(false)));
}

#[test]
fn changes_before_the_chat_opens_go_to_the_new_chat_in_order() {
    let mut d = driver(&resuming("gone"));
    let mut rpc = RpcOutbox::new(false);
    let message = user(&mut d, "hello");
    let model = Input::SetModel {
        model: "sonnet".into(),
    };
    let model = d.input(model, &mut rpc).unwrap().lines;
    feed(&mut d, &lost_result("gone"));
    d.relaunched();
    let hello = d.hello(&mut rpc);
    assert_eq!(&hello[1..], [vec![message], model].concat());
}

#[test]
fn the_new_chat_is_launched_once() {
    let mut d = driver(&resuming("gone"));
    d.exited(&lost("gone"));
    d.relaunched();
    // It has no chat to lose: what it says is only words.
    assert!(d.exited(&lost("gone")).is_empty());
    assert!(!d.relaunch_due());
    // A message after the relaunch is not kept for another.
    user(&mut d, "later");
    assert_eq!(d.hello(&mut RpcOutbox::new(false)).len(), 1);
}

#[test]
fn a_message_to_a_chat_that_opened_is_not_sent_again() {
    let mut d = driver(&resuming(RECORDED));
    user(&mut d, "hello");
    feed(&mut d, RESUME);
    // Nothing would relaunch it; were it asked, the message stays answered.
    d.relaunched();
    assert_eq!(d.hello(&mut RpcOutbox::new(false)).len(), 1);
}

/// The whole relaunch against fake-claude, whose chat to resume is gone.
#[cfg(unix)]
mod process {
    use std::path::PathBuf;
    use std::time::Duration;

    use h7_backend_claude::ClaudeBackend;
    use h7_backend_contract::{EventBody, TurnStatus, codes};
    use h7_backend_runtime::process::{CliEngine, ProcessOptions};
    use h7_backend_runtime::{CliBackend, Engine, Input, SessionEvent, SessionStart};
    use h7_warden::Vault;
    use serde_json::Value;

    /// The fake-claude binary beside this test's (see `session.rs`).
    fn fake_claude() -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        let name = format!("fake-claude{}", std::env::consts::EXE_SUFFIX);
        let dir = exe
            .ancestors()
            .find(|d| d.join(&name).is_file())
            .expect("fake-claude is not built: run `cargo build -p fake-claude`");
        dir.join(name)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_lost_chat_is_relaunched_once_as_a_new_one_that_answers() {
        let chat = tempfile::tempdir().unwrap();
        std::fs::write(chat.path().join("fake-claude.jsonl"), super::TEXT).unwrap();
        std::fs::write(chat.path().join("fake-claude.lost"), "").unwrap();
        let mut start = SessionStart::new("claude", chat.path());
        start.program = Some(fake_claude());
        start.resume = Some("gone".into());
        start.env.insert(
            "CLAUDE_CONFIG_DIR".into(),
            Some(chat.path().join("claude-config").display().to_string()),
        );
        let backend = ClaudeBackend::new().unwrap();
        let driver = CliBackend::driver(&backend, &start).unwrap();
        let (engine, mut events) =
            CliEngine::spawn(driver, &start, &Vault::new(), ProcessOptions::default()).unwrap();
        engine
            .send(Input::User {
                text: "ping".into(),
                images: vec![],
            })
            .await
            .unwrap();
        let mut seen = Vec::new();
        loop {
            match events.recv().await.expect("the session runs") {
                SessionEvent::Backend(e) => {
                    let end = matches!(e.body, EventBody::TurnEnded { .. });
                    seen.push(e.body);
                    if end {
                        break;
                    }
                }
                SessionEvent::Exited { .. } => panic!("ended: {seen:?}"),
            }
        }
        Box::new(engine).stop(Duration::from_secs(2)).await;

        // A write that raced the first exit is not told as lost: the new
        // chat got the message again.
        let coded: Vec<&str> = (seen.iter())
            .filter_map(|b| match b {
                EventBody::Notice { code: Some(c), .. } => Some(c.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(coded, [codes::SESSION_NOT_FOUND], "{seen:?}");
        assert!(
            seen.iter().any(|b| matches!(
                b,
                EventBody::Started {
                    resumed: Some(false),
                    ..
                }
            )),
            "{seen:?}"
        );
        let turns = (seen.iter()).filter(|b| matches!(b, EventBody::TurnStarted));
        assert_eq!(turns.count(), 1, "{seen:?}");
        assert!(
            matches!(
                seen.last(),
                Some(EventBody::TurnEnded {
                    status: TurnStatus::Completed,
                    ..
                })
            ),
            "{seen:?}"
        );

        // Two launches, the second without --resume; the message reached it once.
        let log = std::fs::read_to_string(chat.path().join("fake-claude.log")).unwrap();
        let lines: Vec<Value> = (log.lines())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let launches: Vec<usize> = (0..lines.len()).filter(|i| lines[*i].is_array()).collect();
        assert_eq!(launches.len(), 2, "{log}");
        let has = |at: usize, flag: &str| lines[at].as_array().unwrap().iter().any(|a| a == flag);
        assert!(
            has(launches[0], "--resume") && !has(launches[1], "--resume"),
            "{log}"
        );
        let users = (lines[launches[1]..].iter()).filter(|l| l["type"] == "user");
        assert_eq!(users.count(), 1, "{log}");
    }
}
