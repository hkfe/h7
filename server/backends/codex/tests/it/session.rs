//! Plan 6B Task 17: a Codex session against fake-claude's Codex mode,
//! through `CliEngine` and `BackendSession`, recorded in memory. Never runs
//! the real `codex`.
//!
//! The fake (`fake-claude app-server`) numbers threads `fake-codex-thread`,
//! `-2`, ... per working folder, echoes `"Codex echo: <text>"`, asks request
//! 900 when the text is `approve` and answers `thread/resume` with the id it
//! was asked for. It logs every stdin line to `fake-codex.log`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_backend_codex::CodexBackend;
use h7_backend_contract::{Approval, EventBody};
use h7_backend_runtime::hot::{BackendSession, SessionParts};
use h7_backend_runtime::mirror::kinds;
use h7_backend_runtime::process::{CliEngine, ProcessOptions};
use h7_backend_runtime::testing::{JsonCodec, MemStore};
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{Address, CliBackend, Input, SessionEvent, SessionStart};
use h7_warden::Vault;
use tokio::sync::mpsc;

/// The stop grace given to the session (an API argument, not a test budget).
const GRACE: Duration = Duration::from_secs(5);

/// The fake-claude binary beside this test's. `cargo test --workspace`
/// builds it; when CI tests only some packages, ci.yml builds it first.
fn fake_codex() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let name = format!("fake-claude{}", std::env::consts::EXE_SUFFIX);
    let dir = exe
        .ancestors()
        .find(|d| d.join(&name).is_file())
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    dir.join(name)
}

fn root() -> Address {
    "h7://you/laptop/thread/cx".parse().unwrap()
}

fn fresh_start(chat: &Path) -> SessionStart {
    let mut start = SessionStart::new("codex", chat);
    start.program = Some(fake_codex());
    start
}

struct Running {
    session: BackendSession,
    tap: mpsc::Receiver<SessionEvent>,
}

fn run(start: &SessionStart, store: Arc<MemStore>) -> Running {
    let backend = CodexBackend::new().unwrap();
    let driver = CliBackend::driver(&backend, start).unwrap();
    let (engine, events) =
        CliEngine::spawn(driver, start, &Vault::new(), ProcessOptions::default()).unwrap();
    let (tap_tx, tap) = mpsc::channel(1024);
    let mut parts = SessionParts::new(root(), store, Arc::new(JsonCodec));
    parts.tap = Some(tap_tx);
    Running {
        session: BackendSession::start(Box::new(engine), events, start.clone(), parts),
        tap,
    }
}

async fn say(r: &Running, text: &str) {
    r.session
        .send(
            Input::User {
                text: text.into(),
                images: vec![],
            },
            None,
        )
        .await
        .unwrap();
}

/// Main-agent bodies until the main turn ends. Every `ApprovalNeeded` seen on
/// the way is answered with `answer`, when one is given.
async fn turn(r: &mut Running, answer: Option<Approval>) -> Vec<EventBody> {
    let mut out = Vec::new();
    loop {
        match r.tap.recv().await.expect("the session's tap closed") {
            SessionEvent::Backend(e) => {
                if let (EventBody::ApprovalNeeded { request_id, .. }, Some(approval)) =
                    (&e.body, answer.clone())
                {
                    r.session
                        .send(
                            Input::Approval {
                                request_id: request_id.clone(),
                                approval,
                                mode: None,
                            },
                            None,
                        )
                        .await
                        .unwrap();
                }
                if e.agent.is_none() {
                    let end = matches!(e.body, EventBody::TurnEnded { .. });
                    out.push(e.body);
                    if end {
                        return out;
                    }
                }
            }
            SessionEvent::Exited { .. } => panic!("fake codex exited mid-turn: {out:?}"),
        }
    }
}

fn texts(bodies: &[EventBody]) -> String {
    bodies
        .iter()
        .filter_map(|b| match b {
            EventBody::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn started_in(bodies: &[EventBody], thread: &str) -> bool {
    bodies
        .iter()
        .any(|b| matches!(b, EventBody::Started { session_id, .. } if session_id == thread))
}

/// One echoed turn in a new thread, then a clean stop.
async fn first_session(chat: &Path, store: Arc<MemStore>) -> (Vec<EventBody>, WarmState) {
    let mut r = run(&fresh_start(chat), store);
    say(&r, "hello").await;
    let bodies = turn(&mut r, None).await;
    let warm = r.session.stop(GRACE).await.unwrap();
    (bodies, warm)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_codex_turn_echoes_in_a_new_thread() {
    let chat = tempfile::tempdir().unwrap();
    let (bodies, warm) = first_session(chat.path(), Arc::new(MemStore::default())).await;
    assert!(started_in(&bodies, "fake-codex-thread"), "{bodies:?}");
    assert!(texts(&bodies).contains("Codex echo: hello"), "{bodies:?}");
    assert_eq!(warm.session_id.as_deref(), Some("fake-codex-thread"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_from_the_tap_is_answered_and_recorded() {
    let chat = tempfile::tempdir().unwrap();
    let store = Arc::new(MemStore::default());
    let mut r = run(&fresh_start(chat.path()), store.clone());
    say(&r, "approve").await;
    let bodies = turn(&mut r, Some(Approval::Allow)).await;
    assert!(texts(&bodies).contains("Approval answered"), "{bodies:?}");
    r.session.stop(GRACE).await.unwrap();
    let recorded = store.kinds(&root());
    for kind in [
        kinds::USER_MESSAGE,
        kinds::APPROVAL_NEEDED,
        kinds::APPROVAL,
        kinds::TURN_ENDED,
    ] {
        assert!(recorded.iter().any(|k| k == kind), "{kind} in {recorded:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_warm_codex_thread_resumes_the_same_thread() {
    let chat = tempfile::tempdir().unwrap();
    let store = Arc::new(MemStore::default());
    let (_, warm) = first_session(chat.path(), store.clone()).await;

    let mut again = run(&warm.resume_start(), store);
    say(&again, "back").await;
    let resumed = turn(&mut again, None).await;
    again.session.stop(GRACE).await.unwrap();
    assert!(started_in(&resumed, "fake-codex-thread"), "{resumed:?}");
    assert!(texts(&resumed).contains("Codex echo: back"), "{resumed:?}");
    let log = std::fs::read_to_string(chat.path().join("fake-codex.log")).unwrap();
    assert!(
        log.contains("thread/resume") && log.contains("\"excludeTurns\":true"),
        "{log}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_codex_does_not_have_ends_the_session_and_opens_no_other() {
    let chat = tempfile::tempdir().unwrap();
    let store = Arc::new(MemStore::default());
    let (_, warm) = first_session(chat.path(), store.clone()).await;
    let control = r#"{"fail_resume": "no rollout found for thread id fake-codex-thread"}"#;
    std::fs::write(chat.path().join("fake-codex.control.json"), control).unwrap();

    let mut again = run(&warm.resume_start(), store);
    let mut codes = Vec::new();
    loop {
        match again.tap.recv().await.expect("the session's tap closed") {
            SessionEvent::Exited { expected, .. } => {
                assert!(!expected);
                break;
            }
            SessionEvent::Backend(e) => {
                assert!(!matches!(e.body, EventBody::Started { .. }), "{e:?}");
                if let EventBody::Notice { code, .. } = e.body {
                    codes.extend(code);
                }
            }
        }
    }
    assert_eq!(codes, [h7_backend_contract::codes::SESSION_NOT_FOUND]);
    assert!(again.session.life().unwrap().over());
    let log = std::fs::read_to_string(chat.path().join("fake-codex.log")).unwrap();
    assert_eq!(log.matches("thread/start").count(), 1, "{log}");
}
