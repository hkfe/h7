//! What the environment does to the `claude`s H7 starts: a parent Claude
//! Code session's variables stay out, and `--forward-subagent-text` is
//! asked for only when switched on and listed by `--help`.
//!
//! A test that needs variables set runs again as a child of this test
//! binary with them (see [`rerun`]): this process's own environment never
//! changes.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use h7_claude::complete::{Completion, complete};
use h7_claude::{Claude, ClaudeBackend, Launch, help_answer, help_has, help_has_later};

const CHILD: &str = "H7_CLAUDE_ENV_TEST_CHILD";

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let dir = exe
        .ancestors()
        .find(|d| {
            d.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        })
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    dir.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
}

/// Runs test `name` again in a child of this binary with `vars` set, and
/// fails if it fails. True in that child, where the test does its work.
fn rerun(name: &str, vars: &[(&str, &str)]) -> bool {
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([
        &format!("env::{name}"),
        "--exact",
        "--test-threads=1",
        "--nocapture",
    ]);
    // Only `vars`, whatever shell runs the tests. The environment is built
    // anew: on Windows a removed `Claude_Code_X` would lend its spelling
    // to a `CLAUDE_CODE_X` set after it.
    command.env_clear();
    for (key, value) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if !["CLAUDE", "FAKE_CLAUDE_", "H7_CLAUDE_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            command.env(key, value);
        }
    }
    let out = command
        .env(CHILD, "1")
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{name} in a child:\n{stdout}\n{stderr}"
    );
    false
}

/// Waits up to 10 seconds for `file` and reads it.
fn read_when_there(file: &Path) -> String {
    let start = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(file) {
            return text;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{file:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn names(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

// Run from a Claude Code shell: the chat, h7.complete and the --help
// probe each start a claude without that session's markers, while the
// user's own CLAUDE_CODE_* settings get through. The user's effort level
// goes only for a chat that sets its own effort.
#[test]
fn children_never_see_a_parent_sessions_variables() {
    let markers = [
        ("CLAUDECODE", "1"),
        ("CLAUDE_CODE_ENTRYPOINT", "cli"),
        ("CLAUDE_CODE_SESSION_ID", "s"),
        ("CLAUDE_CODE_MESSAGING_SOCKET", "/tmp/s.sock"),
        ("CLAUDE_CODE_MESSAGING_TOKEN", "secret"),
        ("CLAUDE_CODE_BRIDGE_SESSION_ID", "b"),
        ("CLAUDE_CODE_REMOTE", "true"),
        ("CLAUDE_CODE_REMOTE_SESSION_ID", "r"),
        ("CLAUDE_CODE_FORWARD_SUBAGENT_TEXT", "1"),
        ("CLAUDE_CODE_CHILD_NOTES_DIR", "/tmp/notes"),
        ("CLAUDE_CODE_EXECPATH", "/bin/claude"),
        ("CLAUDE_CODE_SESSION_ATTENDED", "1"),
        ("CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS", "1"),
        ("CLAUDE_PID", "1"),
        ("CLAUDE_EFFORT", "low"),
    ];
    let settings = [
        ("CLAUDE_CODE_EFFORT_LEVEL", "low"),
        ("CLAUDE_CODE_OAUTH_TOKEN", "t"),
        ("CLAUDE_CODE_MAX_OUTPUT_TOKENS", "9"),
        ("CLAUDE_CODE_STOP_HOOK_BLOCK_CAP", "20"),
    ];
    let vars: Vec<_> = markers.iter().chain(&settings).copied().collect();
    if !rerun("children_never_see_a_parent_sessions_variables", &vars) {
        return;
    }
    let seen = [
        "CLAUDE_CODE_EFFORT_LEVEL",
        "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_STOP_HOOK_BLOCK_CAP",
    ];

    // A chat.
    let dir = tempfile::tempdir().unwrap();
    let (claude, _events) = Claude::spawn(&Launch::new(fake_claude(), dir.path())).unwrap();
    let env = read_when_there(&dir.path().join("fake-claude.env"));
    claude.stop();
    assert_eq!(names(&env), seen, "chat");

    // A chat with an effort of its own: the user's level would override it.
    let dir = tempfile::tempdir().unwrap();
    let mut launch = Launch::new(fake_claude(), dir.path());
    launch.effort = Some("high".into());
    let (claude, _events) = Claude::spawn(&launch).unwrap();
    let env = read_when_there(&dir.path().join("fake-claude.env"));
    claude.stop();
    assert_eq!(names(&env), seen[1..], "chat with an effort");

    // h7.complete.
    let dir = tempfile::tempdir().unwrap();
    let ask = Completion {
        model: "haiku".into(),
        prompt: "Name this chat.".into(),
        max_tokens: 30,
    };
    let answer = complete(&fake_claude(), dir.path(), &ask, Duration::from_secs(20));
    assert_eq!(answer, Ok("Fake answer".into()));
    let env = std::fs::read_to_string(dir.path().join("fake-claude.env")).unwrap();
    assert_eq!(names(&env), seen, "complete");

    // The --help probe: fake-claude lists what it was given.
    for name in seen {
        assert!(help_has(&fake_claude(), &format!("--env-{name}")), "{name}");
    }
    for (name, _) in markers {
        assert!(
            !help_has(&fake_claude(), &format!("--env-{name}")),
            "{name}"
        );
    }
}

fn h7_launch() -> h7_backend::Launch {
    h7_backend::Launch {
        cwd: "/w".into(),
        ..h7_backend::Launch::default()
    }
}

/// Whether `backend`'s launches pass the flag once its probe has answered.
fn forwards(backend: &ClaudeBackend) -> bool {
    let start = Instant::now();
    while help_has_later(backend.program(), "--forward-subagent-text").is_none() {
        assert!(start.elapsed() < Duration::from_secs(10), "no probe answer");
        std::thread::sleep(Duration::from_millis(20));
    }
    let launch = backend.launch(&h7_launch()).unwrap();
    let flag = launch
        .args()
        .contains(&"--forward-subagent-text".to_string());
    assert_eq!(flag, launch.forward_subagent_text);
    flag
}

// A CLI that lists the flag: on, it is passed; off, it is not; and
// H7_CLAUDE_FORWARD_SUBAGENT_TEXT=1 is what turns it on.
#[test]
fn subagent_text_is_asked_for_only_when_on_and_listed() {
    let vars = [
        ("FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
        ("H7_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
    ];
    if !rerun("subagent_text_is_asked_for_only_when_on_and_listed", &vars) {
        return;
    }
    assert!(forwards(&ClaudeBackend::forwarding_subagent_text(
        fake_claude(),
        true
    )));
    assert!(!forwards(&ClaudeBackend::forwarding_subagent_text(
        fake_claude(),
        false
    )));
    assert!(forwards(&ClaudeBackend::new(fake_claude())));
}

// A CLI that does not list the flag never gets it, even when on; and
// without H7_CLAUDE_FORWARD_SUBAGENT_TEXT it is off.
#[test]
fn subagent_text_is_not_asked_of_a_cli_without_the_flag() {
    if !rerun("subagent_text_is_not_asked_of_a_cli_without_the_flag", &[]) {
        return;
    }
    assert!(!forwards(&ClaudeBackend::forwarding_subagent_text(
        fake_claude(),
        true
    )));
    assert!(!forwards(&ClaudeBackend::new(fake_claude())));
}

// A CLI that lists the flag does not get it unless the switch is 1: not
// when it is unset, nor when it is 0.
#[test]
fn subagent_text_is_off_by_default() {
    let vars = [("FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT", "1")];
    if !rerun("subagent_text_is_off_by_default", &vars) {
        return;
    }
    assert!(help_has(&fake_claude(), "--forward-subagent-text"));
    assert!(!forwards(&ClaudeBackend::new(fake_claude())));
}

#[test]
fn subagent_text_is_off_when_switched_to_0() {
    let vars = [
        ("FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
        ("H7_CLAUDE_FORWARD_SUBAGENT_TEXT", "0"),
    ];
    if !rerun("subagent_text_is_off_when_switched_to_0", &vars) {
        return;
    }
    assert!(help_has(&fake_claude(), "--forward-subagent-text"));
    assert!(!forwards(&ClaudeBackend::new(fake_claude())));
}

/// Waits up to 10 seconds for the probe of `program` to answer.
fn answered(program: &Path) -> bool {
    let start = Instant::now();
    loop {
        if let Some(has) = help_answer(program, "--forward-subagent-text") {
            return has;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no probe answer");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// Switched on, building the backend runs nothing; the server's startup
// probe does, and a chat after its answer gets the flag.
#[test]
fn a_chat_after_the_startup_probe_gets_subagent_text() {
    let vars = [
        ("FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
        ("H7_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
    ];
    if !rerun("a_chat_after_the_startup_probe_gets_subagent_text", &vars) {
        return;
    }
    let program = fake_claude();
    let backend = ClaudeBackend::new(&program);
    // A fake-claude --help answers well within this when it is run.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(help_answer(&program, "--forward-subagent-text"), None);
    backend.start_probe();
    assert!(answered(&program));
    assert!(backend.launch(&h7_launch()).unwrap().forward_subagent_text);
}

// A chat launched before a slow --help answers goes without the flag
// (a launch never waits for it); the next one, after the answer, has it.
#[test]
fn a_chat_before_the_probe_answers_goes_without_subagent_text() {
    let vars = [
        ("FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
        ("FAKE_CLAUDE_HELP_DELAY_MS", "1500"),
        ("H7_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
    ];
    if !rerun(
        "a_chat_before_the_probe_answers_goes_without_subagent_text",
        &vars,
    ) {
        return;
    }
    let program = fake_claude();
    let backend = ClaudeBackend::new(&program);
    backend.start_probe();
    assert!(!backend.launch(&h7_launch()).unwrap().forward_subagent_text);
    assert!(answered(&program));
    assert!(backend.launch(&h7_launch()).unwrap().forward_subagent_text);
}

// A --help that prints its text but then fails is no answer: nothing it
// printed is believed, so nothing is kept as known.
#[test]
fn a_help_that_fails_is_no_answer() {
    let vars = [
        ("FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT", "1"),
        ("FAKE_CLAUDE_HELP_FAILS", "1"),
    ];
    if !rerun("a_help_that_fails_is_no_answer", &vars) {
        return;
    }
    let program = fake_claude();
    assert!(!help_has(&program, "--forward-subagent-text"));
    assert!(!help_has(&program, "--fork-session"));
    assert_eq!(help_has_later(&program, "--forward-subagent-text"), None);
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(help_has_later(&program, "--forward-subagent-text"), None);
    assert_eq!(help_answer(&program, "--forward-subagent-text"), None);
}
