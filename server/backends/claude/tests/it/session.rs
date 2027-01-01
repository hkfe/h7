//! Plan 6B Task 16: a Claude session against fake-claude, recorded through
//! the kernel store seam. Never runs the real `claude`. Unix only, as every
//! process test of the backend runtime (the plan's Global Constraints).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_backend_claude::{ClaudeBackend, ClaudeDriver, ClaudeTaint};
use h7_backend_contract::{Approval, Backend, EventBody};
use h7_backend_runtime::hot::{BackendSession, Children, SessionParts};
use h7_backend_runtime::mirror::kinds;
use h7_backend_runtime::process::{CliEngine, ProcessOptions};
use h7_backend_runtime::testing::{JsonCodec, MemStore};
use h7_backend_runtime::{Address, CliBackend, Input, SessionEvent, SessionStart, taint};
use h7_warden::Vault;
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// The fake-claude binary beside this test's. `cargo test --workspace`
/// builds it; when CI tests only some packages, ci.yml builds it first.
fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let name = format!("fake-claude{}", std::env::consts::EXE_SUFFIX);
    let dir = exe
        .ancestors()
        .find(|d| d.join(&name).is_file())
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    dir.join(name)
}

/// The recorded scenario, with the subagent keyed as the spike saw it:
/// `agent_id` on its lines and a `task_started` before its first one.
fn scenario(dir: &Path) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../devtools/fake-claude/scenarios/subagents/fake-claude.jsonl");
    let mut out = Vec::new();
    let mut started = false;
    for line in std::fs::read_to_string(source).unwrap().lines() {
        let Ok(mut value) = serde_json::from_str::<Value>(line) else {
            out.push(line.to_owned());
            continue;
        };
        if value["parent_tool_use_id"] == "toolu_task1" {
            if !started {
                let task = json!({"type": "system", "subtype": "task_started", "task_id": "agent-a1", "tool_use_id": "toolu_task1",
                    "description": "audit the auth module", "session_id": value["session_id"].clone()});
                out.push(task.to_string());
                started = true;
            }
            value["agent_id"] = json!("agent-a1");
        }
        out.push(value.to_string());
    }
    assert!(started, "the scenario has subagent lines");
    std::fs::write(dir.join("fake-claude.jsonl"), out.join("\n") + "\n").unwrap();
}

#[derive(Default)]
struct SeenChildren(Mutex<Vec<Address>>);

impl Children for SeenChildren {
    fn opened(&self, child: &Address, _parent: &Address, _opaque: bool) {
        self.0.lock().unwrap().push(child.clone());
    }
}

async fn next(tap: &mut mpsc::Receiver<SessionEvent>) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(20), tap.recv())
        .await
        .expect("fake-claude answers")
        .expect("the session runs")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_subagent_is_mirrored_approved_recorded_and_resumable() {
    let chat = tempfile::tempdir().unwrap();
    scenario(chat.path());
    let mut start = SessionStart::new("claude", chat.path());
    start.program = Some(fake_claude());
    // Keep fake-claude's chat store inside the temp folder.
    start.env.insert(
        "CLAUDE_CONFIG_DIR".into(),
        Some(chat.path().join("claude-config").display().to_string()),
    );
    let backend = ClaudeBackend::new().unwrap();
    let driver = CliBackend::driver(&backend, &start).unwrap();
    let (engine, events) =
        CliEngine::spawn(driver, &start, &Vault::new(), ProcessOptions::default()).unwrap();
    let store = Arc::new(MemStore::default());
    let seen = Arc::new(SeenChildren::default());
    let root: Address = "h7://you/laptop/thread/e2e".parse().unwrap();
    let (tap_tx, mut tap) = mpsc::channel(1024);
    let mut parts = SessionParts::new(root.clone(), store.clone(), Arc::new(JsonCodec));
    parts.taint = Arc::new(ClaudeTaint);
    parts.support = backend.manifest().capabilities.subagents;
    parts.children = seen.clone();
    parts.tap = Some(tap_tx);
    let session = BackendSession::start(Box::new(engine), events, start, parts);
    session
        .send(
            Input::User {
                text: "audit the auth module".into(),
                images: vec![],
            },
            None,
        )
        .await
        .unwrap();

    // The subagent's Bash call asks; the test is the gate and allows it.
    // One overall bound on the turn, so a fake that never ends it fails fast.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut approved = false;
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the turn did not end within 60 s"
        );
        match next(&mut tap).await {
            SessionEvent::Backend(e) => match e.body {
                EventBody::ApprovalNeeded { request_id, .. } if !approved => {
                    assert_eq!(
                        e.agent.as_ref().map(|a| a.as_str()),
                        Some("toolu_task1"),
                        "the subagent asked"
                    );
                    session
                        .send(
                            Input::Approval {
                                request_id,
                                approval: Approval::Allow,
                                mode: None,
                            },
                            None,
                        )
                        .await
                        .unwrap();
                    approved = true;
                }
                EventBody::TurnEnded { .. } if e.agent.is_none() => break,
                _ => {}
            },
            SessionEvent::Exited { .. } => panic!("fake-claude exited mid-turn"),
        }
    }
    assert!(approved);
    let warm = session.stop(Duration::from_secs(5)).await.unwrap();

    let child = root.child("agent", "toolu_task1").unwrap();
    // agent_id, task_started and the tool use id all name one subagent.
    let threads: std::collections::BTreeSet<Address> =
        store.all().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        threads,
        [root.clone(), child.clone()].into_iter().collect(),
        "no implicit second child for agent-a1"
    );
    assert_eq!(
        *seen.0.lock().unwrap(),
        std::slice::from_ref(&child),
        "the child was registered once, before its first entry"
    );
    let in_child = store.kinds(&child);
    assert_eq!(
        in_child.first().map(String::as_str),
        Some(kinds::AGENT_STARTED),
        "{in_child:?}"
    );
    assert_eq!(
        in_child.last().map(String::as_str),
        Some(kinds::AGENT_ENDED),
        "{in_child:?}"
    );
    for kind in [kinds::APPROVAL_NEEDED, kinds::APPROVAL, kinds::TOOL_CALL] {
        assert!(in_child.iter().any(|k| k == kind), "{kind} in {in_child:?}");
    }
    let in_root = store.kinds(&root);
    assert_eq!(
        in_root.first().map(String::as_str),
        Some(kinds::USER_MESSAGE),
        "{in_root:?}"
    );
    assert!(
        in_root.iter().any(|k| k == kinds::AGENT_STARTED)
            && in_root.iter().any(|k| k == kinds::AGENT_ENDED),
        "{in_root:?}"
    );
    assert!(
        !in_root
            .iter()
            .any(|k| k == kinds::APPROVAL_NEEDED || k == kinds::APPROVAL),
        "the subagent's ask is in its own thread"
    );
    // Taint (Decision 13): the child's own start takes its spawner's (the main
    // agent: clean); what the subagent produced is another agent's.
    for entry in store.entries(&child) {
        match entry.kind.as_str() {
            k if k == kinds::AGENT_STARTED || k == kinds::AGENT_REOPENED => {
                assert_eq!(entry.taint & taint::OTHER_AGENT, 0, "{k}")
            }
            k if k == kinds::APPROVAL => assert_eq!(entry.taint, taint::CLEAN, "H7's own answer"),
            k => assert_ne!(entry.taint & taint::OTHER_AGENT, 0, "{k}"),
        }
    }
    assert!(
        store.entries(&child).iter().all(|e| e.actor == child),
        "the subagent is the actor of its own entries"
    );

    // fake-claude saw the stdio permission flag and H7's allow.
    let log = std::fs::read_to_string(chat.path().join("fake-claude.log")).unwrap();
    assert!(log.contains("--permission-prompt-tool"));
    assert!(log.contains("\"behavior\":\"allow\""));

    // Warm: the reported session, the closed child, and a resume.
    assert_eq!(
        warm.session_id.as_deref(),
        Some("00000000-0000-0000-0000-0000000000b2")
    );
    assert!(
        warm.mirror
            .agents
            .iter()
            .any(|(id, a)| id.as_str() == "toolu_task1" && !a.open && a.address == child)
    );
    let resume = ClaudeDriver::new(backend.manifest(), &warm.resume_start())
        .unwrap()
        .args();
    let at = resume.iter().position(|a| a == "--resume").unwrap();
    assert_eq!(resume[at + 1], "00000000-0000-0000-0000-0000000000b2");
}
