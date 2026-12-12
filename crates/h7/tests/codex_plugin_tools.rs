#![allow(clippy::unwrap_used, clippy::expect_used)]
//! End-to-end: plugin tools in Codex sessions, against the stand-in
//! `fake_codex`, with the real `h7` binary (server, `run`, `approve` and the
//! MCP bridge the stand-in starts). Every plugin tool call Codex makes waits
//! for an H7 approval of kind `plugin`, whatever Codex's approval policy.
//!
//! A file of its own: the interrupt test talks to the server through
//! `h7_client`, which finds the server through `H7_HOME` in this process's
//! environment, so every test here holds `TempHome` (and its lock).

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use h7_protocol::test_support::TempHome;

const WAIT: Duration = Duration::from_secs(30);

/// The `fake_codex` example of `h7-server`, built once per test run.
fn fake_codex() -> &'static Path {
    use std::sync::OnceLock;

    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let output = Command::new(cargo)
            .args([
                "build",
                "--quiet",
                "-p",
                "h7-server",
                "--example",
                "fake_codex",
                "--message-format=json",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(output.status.success(), "building fake_codex failed");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "fake_codex")
            .filter_map(|m| m["executable"].as_str().map(PathBuf::from))
            .next_back()
            .expect("cargo reported no executable for fake_codex")
    })
}

/// `h7` under `home`, with the stand-in as `codex`.
fn h7(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_h7"));
    command
        .env("H7_HOME", home)
        .env("H7_CODEX_BIN", fake_codex())
        .env_remove("H7_SERVER_EXE")
        .stdin(Stdio::null());
    command
}

/// Stops the test's server when dropped.
struct ServerGuard<'a>(&'a Path);

impl Drop for ServerGuard<'_> {
    fn drop(&mut self) {
        let _ = h7(self.0).args(["server", "stop"]).output();
    }
}

/// Kills the child when dropped, so a failing test leaves no process behind.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../h7-plugin/tests/plugins/");

/// Installs the test-only `notes` plugin (its `note_add` tool answers `saved
/// note <n>`, counting the calls that ran) and any `extra` plugins given as
/// (name, source).
fn plugins(home: &Path, extra: &[(&str, &str)]) {
    let notes = home.join("plugins").join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::copy(
        format!("{FIXTURES}notes/init.luau"),
        notes.join("init.luau"),
    )
    .unwrap();
    for (name, source) in extra {
        let dir = home.join("plugins").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("init.luau"), source).unwrap();
    }
}

/// A running `h7 run --backend codex`.
struct Run {
    child: ChildGuard,
    id: String,
    stderr: std::thread::JoinHandle<String>,
}

/// Starts `h7 run --backend codex [extra...] <prompt>` and reads its session id.
fn start(home: &Path, extra: &[&str], prompt: &str) -> Run {
    let mut child = ChildGuard(
        h7(home)
            .args(["run", "--backend", "codex"])
            .args(extra)
            .arg(prompt)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stderr = BufReader::new(child.0.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    let id = line
        .trim()
        .strip_prefix("session ")
        .unwrap_or_else(|| panic!("no session line: {line:?}"))
        .to_string();
    // Keep draining stderr, so the run never blocks on a full pipe.
    let stderr = std::thread::spawn(move || {
        let mut rest = String::new();
        let _ = stderr.read_to_string(&mut rest);
        rest
    });
    Run { child, id, stderr }
}

/// Waits for the run to exit; its status, stdout and stderr.
fn finish(mut run: Run) -> (ExitStatus, String, String) {
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = run.child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the run did not exit");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut out = String::new();
    run.child
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    (status, out, run.stderr.join().unwrap())
}

/// The session's log.
fn log(home: &Path, id: &str) -> String {
    std::fs::read_to_string(home.join("sessions").join(format!("{id}.jsonl"))).unwrap_or_default()
}

/// Waits until the session has asked for approval `approval`.
fn wait_requested(home: &Path, id: &str, approval: &str) {
    let needle = format!("\"type\":\"approval_requested\",\"id\":\"{approval}\"");
    let deadline = Instant::now() + WAIT;
    while !log(home, id).contains(&needle) {
        assert!(
            Instant::now() < deadline,
            "no request for {approval}: {}",
            log(home, id)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Answers approval `approval` of session `id`.
fn answer(home: &Path, id: &str, approval: &str, approve: bool) {
    let mut command = h7(home);
    command.args(["approve", id, approval]);
    if !approve {
        command.arg("--deny");
    }
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The `[approval ...]` lines of a run's output.
fn approval_lines(out: &str) -> Vec<&str> {
    out.lines()
        .filter(|l| l.starts_with("[approval "))
        .collect()
}

/// In every permission mode, Codex's call to a plugin tool waits for H7's
/// approval and runs once approved. In `default` and `read-only` the stand-in
/// asks first, as Codex does (an MCP elicitation); H7 accepts that question
/// itself, so the user is asked once. Under `full-access` Codex never asks,
/// and H7 still does.
#[test]
fn a_codex_plugin_tool_call_runs_only_after_h7_approves_it_in_every_mode() {
    let home = TempHome::new();
    let home = home.path();
    let _server = ServerGuard(home);
    plugins(home, &[]);

    for (n, mode) in ["default", "read-only", "full-access"].iter().enumerate() {
        let run = start(home, &["--permission-mode", mode], "plugin");
        wait_requested(home, &run.id, "h7-tool-1");
        let id = run.id.clone();
        answer(home, &id, "h7-tool-1", true);
        let (status, out, err) = finish(run);
        assert!(status.success(), "{mode}: {out}\n{err}");
        assert_eq!(
            approval_lines(&out),
            [r#"[approval h7-tool-1] h7.note_add {"text":"from codex"}"#],
            "{mode}: {out}"
        );
        assert!(out.contains("[approved h7-tool-1]"), "{mode}: {out}");
        assert!(
            out.trim_end()
                .ends_with(&format!("tool: saved note {}", n + 1)),
            "{mode}: {out}"
        );
        let log = log(home, &id);
        assert!(log.contains("\"kind\":\"plugin\""), "{log}");
        assert_eq!(
            log.matches("\"type\":\"approval_requested\"").count(),
            1,
            "{mode}: asked more than once: {log}"
        );
        // Codex's own question reached H7 (and was answered by it) except
        // under full-access, where Codex does not ask.
        assert_eq!(
            log.contains("mcpServer/elicitation/request"),
            *mode != "full-access",
            "{mode}: {log}"
        );
    }
}

/// A denied call does not run: the agent gets an error result, and the next
/// approved call is the plugin's first.
#[test]
fn a_denied_codex_plugin_tool_call_does_not_run() {
    let home = TempHome::new();
    let home = home.path();
    let _server = ServerGuard(home);
    plugins(home, &[]);

    for mode in ["default", "full-access"] {
        let run = start(home, &["--permission-mode", mode], "plugin");
        wait_requested(home, &run.id, "h7-tool-1");
        let id = run.id.clone();
        answer(home, &id, "h7-tool-1", false);
        let (status, out, err) = finish(run);
        assert!(status.success(), "{mode}: {out}\n{err}");
        assert!(out.contains("[denied h7-tool-1]"), "{mode}: {out}");
        assert!(
            out.trim_end()
                .ends_with("tool failed: not approved: the plugin tool note_add did not run"),
            "{mode}: {out}"
        );
    }
    let run = start(home, &[], "plugin");
    wait_requested(home, &run.id, "h7-tool-1");
    let id = run.id.clone();
    answer(home, &id, "h7-tool-1", true);
    let (_, out, _) = finish(run);
    assert!(out.trim_end().ends_with("tool: saved note 1"), "{out}");
}

/// An interrupt while the approval is pending denies it: the tool does not
/// run, the turn ends and the session stays usable.
#[test]
fn an_interrupt_during_a_pending_codex_plugin_tool_approval_denies_it() {
    use h7_client::{Client, ConnectOptions};
    use h7_protocol::methods::{ClientKind, Empty, SessionIdParams, method};

    let temp = TempHome::new();
    let home = temp.path();
    let _server = ServerGuard(home);
    plugins(home, &[]);

    let run = start(home, &[], "plugin");
    wait_requested(home, &run.id, "h7-tool-1");
    let id = run.id.clone();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let client = Client::connect(ConnectOptions {
            autostart: false,
            kind: ClientKind::Other,
            capabilities: vec![],
        })
        .await
        .unwrap();
        let _: Empty = client
            .request(
                method::SESSION_INTERRUPT,
                SessionIdParams {
                    session_id: id.clone(),
                },
            )
            .await
            .unwrap();
    });
    let (_, out, err) = finish(run);
    assert!(out.contains("[denied h7-tool-1]"), "{out}\n{err}");
    assert!(!out.contains("saved note"), "{out}");
    // A late answer finds nothing to answer.
    let late = h7(home)
        .args(["approve", &id, "h7-tool-1"])
        .output()
        .unwrap();
    assert!(!late.status.success());

    // The same session goes on, and the denied call never ran.
    let send = std::thread::spawn({
        let home = home.to_path_buf();
        let id = id.clone();
        move || h7(&home).args(["send", &id, "plugin"]).output().unwrap()
    });
    wait_requested(home, &id, "h7-tool-2");
    answer(home, &id, "h7-tool-2", true);
    let send = send.join().unwrap();
    let out = String::from_utf8_lossy(&send.stdout);
    assert!(out.trim_end().ends_with("tool: saved note 1"), "{out}");
}

/// A plugin hook may approve kind `plugin`: the call runs with no one
/// answering.
#[test]
fn a_plugin_hook_can_approve_a_codex_plugin_tool_call() {
    let home = TempHome::new();
    let home = home.path();
    let _server = ServerGuard(home);
    let allow = r#"h7.on("approval_requested", function(event, ctx)
        if event.kind == "plugin" then ctx.approve(event.id, true) end
    end)"#;
    plugins(home, &[("allow-plugin-tools", allow)]);

    let run = start(home, &["--permission-mode", "full-access"], "plugin");
    let (status, out, err) = finish(run);
    assert!(status.success(), "{out}\n{err}");
    assert!(out.contains("[approval h7-tool-1]"), "{out}");
    assert!(out.contains("[approved h7-tool-1]"), "{out}");
    assert!(out.trim_end().ends_with("tool: saved note 1"), "{out}");
}
