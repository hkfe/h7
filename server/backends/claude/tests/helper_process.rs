//! A helper call against fake-claude through the runtime's `helper::ask`:
//! the prompt goes in on stdin, the system prompt in a file that is gone
//! after the call, and a CLI that hangs ends the call at the timeout. Never
//! runs the real `claude`. Unix only, as every process test of the backend
//! runtime.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use h7_backend_claude::ClaudeBackend;
use h7_backend_runtime::LaunchSpec;
use h7_backend_runtime::helper::{self, HelperAnswer, HelperAsk, HelperCli, HelperError};
use h7_backend_runtime::launch::SpawnError;
use h7_warden::Vault;
use serde_json::Value;

/// The fake-claude binary beside this test's (built by `cargo test
/// --workspace`, or by ci.yml first).
fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let name = format!("fake-claude{}", std::env::consts::EXE_SUFFIX);
    let dir = exe
        .ancestors()
        .find(|d| d.join(&name).is_file())
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    dir.join(name)
}

/// Claude's helper with fake-claude as its program.
struct Fake(ClaudeBackend);

impl HelperCli for Fake {
    fn small_model(&self) -> &str {
        self.0.small_model()
    }

    fn launch(&self, ask: &HelperAsk, cwd: &Path, system: Option<&Path>) -> LaunchSpec {
        let mut spec = self.0.launch(ask, cwd, system);
        spec.program = fake_claude();
        spec
    }

    fn answer(&self, stdout: &str) -> Result<HelperAnswer, HelperError> {
        self.0.answer(stdout)
    }
}

fn fake() -> Fake {
    Fake(ClaudeBackend::new().unwrap())
}

fn question(system: Option<&str>) -> HelperAsk {
    HelperAsk {
        model: "haiku".into(),
        prompt: "Name this chat".into(),
        system: system.map(String::from),
        max_tokens: 3,
    }
}

/// The `{"prompt": ...}` lines fake-claude logged.
fn asked(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v.get("prompt").is_some())
        .collect()
}

#[tokio::test]
async fn a_helper_call_answers_with_the_cli_text_cut_to_max_tokens() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("fake-claude.control.json"),
        r#"{"complete": "A short title that runs on"}"#,
    )
    .unwrap();
    let answer = helper::ask(
        &fake(),
        &question(Some("Be brief")),
        dir.path(),
        &Vault::new(),
        Duration::from_secs(60),
    )
    .await
    .unwrap();
    assert_eq!(
        answer.text, "A short titl",
        "3 tokens are about 12 characters"
    );
    let logged = asked(dir.path());
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0]["prompt"], "Name this chat");
    assert_eq!(logged[0]["system"], "Be brief");
    assert_eq!(logged[0]["max_thinking_tokens"], "0");
    let file = launched(dir.path())
        .windows(2)
        .find(|w| w[0] == "--system-prompt-file")
        .map(|w| PathBuf::from(&w[1]))
        .expect("the system prompt went in a file");
    assert!(
        !file.exists(),
        "the system prompt file is gone after the call"
    );
}

/// The arguments of fake-claude's one launch.
fn launched(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap_or_default()
        .lines()
        .find_map(|l| serde_json::from_str::<Vec<String>>(l).ok())
        .expect("fake-claude logged its arguments")
}

#[tokio::test]
async fn an_error_result_is_a_failed_call() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("fake-claude.control.json"),
        r#"{"complete_error": "overloaded"}"#,
    )
    .unwrap();
    let err = helper::ask(
        &fake(),
        &question(None),
        dir.path(),
        &Vault::new(),
        Duration::from_secs(60),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, HelperError::Failed { why, .. } if why == "overloaded"),
        "{err:?}"
    );
    assert_eq!(err.code(), "h7/backend_helper_failed");
}

#[tokio::test]
async fn a_cli_that_does_not_answer_in_time_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("fake-claude.control.json"),
        r#"{"complete_hang": 30}"#,
    )
    .unwrap();
    let limit = Duration::from_millis(300);
    let err = helper::ask(&fake(), &question(None), dir.path(), &Vault::new(), limit)
        .await
        .unwrap_err();
    assert!(
        matches!(err, HelperError::TimedOut(t) if t == limit),
        "{err:?}"
    );
    assert_eq!(err.code(), "h7/backend_helper_failed");
}

#[tokio::test]
async fn a_missing_cli_names_how_to_install_it() {
    let dir = tempfile::tempdir().unwrap();
    struct Missing(ClaudeBackend);
    impl HelperCli for Missing {
        fn small_model(&self) -> &str {
            self.0.small_model()
        }
        fn launch(&self, ask: &HelperAsk, cwd: &Path, system: Option<&Path>) -> LaunchSpec {
            let mut spec = self.0.launch(ask, cwd, system);
            spec.program = "h7-no-such-cli".into();
            spec
        }
        fn answer(&self, stdout: &str) -> Result<HelperAnswer, HelperError> {
            self.0.answer(stdout)
        }
    }
    let err = helper::ask(
        &Missing(ClaudeBackend::new().unwrap()),
        &question(None),
        dir.path(),
        &Vault::new(),
        Duration::from_secs(60),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code(), "h7/backend_spawn_failed");
    assert!(
        matches!(&err, HelperError::Spawn(SpawnError::NotFound { hint: Some(h), .. }) if h.contains("npm install")),
        "{err:?}"
    );
}
