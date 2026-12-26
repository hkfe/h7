//! `Claude` against the fake `claude`, which replays recorded output.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use h7_backend::Backend;
use h7_claude::{Approval, Claude, ClaudeBackend, Event, Launch};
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
    Claude::spawn(&Launch::new(fake_claude(), dir)).expect("spawn")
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

/// The stdin lines after argv and the optional initialize request.
fn logged(dir: &Path) -> Vec<Value> {
    let log = std::fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
    let mut lines = log.lines().skip(1).peekable();
    let _ = lines.next_if_eq(&h7_claude::initialize(&[]));
    lines.map(|l| serde_json::from_str(l).unwrap()).collect()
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

// A message written into the running turn has an id, and an interrupt
// before Claude read it has the CLI drop it: it would go on with it.
#[test]
fn an_interrupt_drops_a_steered_message_claude_has_not_read() {
    let dir = chat_dir("approval_allow.jsonl");
    std::fs::write(dir.path().join("fake-claude.steer"), "").unwrap();
    let (mut claude, events) = start(dir.path());
    assert!(!claude.steers());
    claude.send("create a file").unwrap();
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    assert!(claude.steers());
    claude.steer("a", "also the docs", &[]).unwrap();
    claude.interrupt().unwrap();
    let dropped = Event::Steered {
        id: "a".into(),
        taken: false,
    };
    until(&events, |e| *e == dropped);
    claude.interrupt().unwrap();
    claude.stop();
    let lines = logged(dir.path());
    assert_eq!(lines[1]["uuid"], "a");
    assert_eq!(lines[1]["message"]["content"], "also the docs");
    assert_eq!(lines[2]["request"]["cancel_queued"], true);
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
    let seen = until(&events, |e| matches!(e, Event::ModeChanged { .. }));
    assert!(seen.contains(&Event::ModelChanged {
        model: "haiku".into()
    }));
    claude.interrupt().unwrap();
    claude.stop();
    let lines = logged(dir.path());
    assert_eq!(
        lines[0]["request"],
        json!({"subtype": "set_model", "model": "haiku"})
    );
    assert_eq!(lines[1]["request_id"], "h7-2");
    assert_eq!(lines[2]["request_id"], "h7-3");
    assert_eq!(lines[2]["request"]["subtype"], "interrupt");
}

// An older CLI refuses `initialize`, or never answers it: the chat runs as
// before, nobody is told, and the built-in models stay.
#[test]
fn a_claude_without_initialize_works_as_before() {
    for control in [r#"{"refuse":"unsupported"}"#, r#"{"initialize":false}"#] {
        let dir = chat_dir("text.jsonl");
        std::fs::write(dir.path().join("fake-claude.control.json"), control).unwrap();
        let (mut claude, events) = start(dir.path());
        claude.send("hi").unwrap();
        let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
        assert!(matches!(seen[0], Event::Started { .. }), "{seen:?}");
        assert!(
            !seen.iter().any(|e| matches!(e, Event::Notice { .. })),
            "{control}: {seen:?}"
        );
        claude.stop();
        let catalog = ClaudeBackend::new(fake_claude()).catalog().unwrap();
        assert_eq!(catalog, h7_claude::catalog(), "{control}");
    }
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

// A message only queued for the writer was taken as written: a crash
// before the write said "accepted" for a message `claude` never had.
#[test]
fn a_message_is_written_only_once_claude_takes_it() {
    let dir = chat_dir("text.jsonl");
    let (mut claude, events) = start(dir.path());
    claude.send("hi").unwrap();
    let sent = claude.last_sent();
    assert!(sent.wait(Duration::from_secs(10)));
    assert!(sent.done());
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    claude.close();

    let dir = chat_dir("text.jsonl");
    std::fs::write(dir.path().join("fake-claude.stall"), "").unwrap();
    let (mut claude, _events) = start(dir.path());
    // More than any pipe holds: it waits in the writer.
    claude.send(&"x".repeat(1024 * 1024)).unwrap();
    let sent = claude.last_sent();
    assert!(!sent.wait(Duration::from_millis(300)));
    assert!(!sent.done());
    // Its write began: claude may have read some of it.
    assert!(sent.begun());
    // The next waits behind it: claude surely never had it.
    claude.send("and this").unwrap();
    let next = claude.last_sent();
    assert!(!next.begun() && !next.done());
}

/// H7's server for thread t1, with its config at `file` (not written).
fn h7_server(file: &Path) -> h7_backend::McpServer {
    h7_backend::McpServer {
        command: "h7-server".into(),
        args: vec!["mcp".into(), "--thread".into(), "t1".into()],
        env: BTreeMap::from([("H7_MCP_TOKEN".to_owned(), "secret".to_owned())]),
        config_file: Some(file.to_path_buf()),
    }
}

#[test]
fn a_launch_with_h7s_server_passes_its_config_and_turns_tool_search_off() {
    let dir = chat_dir("text.jsonl");
    // In a folder of its own with a space, as a Windows home may be.
    let folder = dir.path().join("run mcp");
    std::fs::create_dir(&folder).unwrap();
    let config = folder.join("t1-ab.json");
    let server = h7_server(&config);
    let generated = h7_claude::launch::mcp_config(&server);
    std::fs::write(&config, generated.to_string()).unwrap();
    let mut launch = Launch::new(fake_claude(), dir.path());
    launch.mcp = Some(server.clone());
    let (mut claude, events) = Claude::spawn(&launch).expect("spawn");
    claude.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    claude.stop();
    let args = logged_args(dir.path());
    let at = args.iter().position(|a| a == "--mcp-config").unwrap();
    assert_eq!(Path::new(&args[at + 1]), config);
    assert!(!args.iter().any(|a| a.contains("secret")));
    // The CLI opened and parsed the file it was given.
    let read = std::fs::read_to_string(dir.path().join("fake-claude.mcp-config.json")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&read).unwrap(), generated);
    let tool_search = std::fs::read_to_string(dir.path().join("fake-claude.tool-search"));
    assert_eq!(tool_search.unwrap(), "false");

    // A file removed too early stops the CLI before its first turn.
    let dir = chat_dir("text.jsonl");
    let mut launch = Launch::new(fake_claude(), dir.path());
    launch.mcp = Some(h7_server(&dir.path().join("gone.json")));
    let (mut claude, events) = Claude::spawn(&launch).expect("spawn");
    let _ = claude.send("hi");
    let seen = until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(!seen.iter().any(|e| matches!(e, Event::TurnEnded { .. })));
    claude.stop();

    // Without the server the CLI's environment is left alone.
    if std::env::var_os("ENABLE_TOOL_SEARCH").is_none() {
        let dir = chat_dir("text.jsonl");
        let (mut claude, events) = start(dir.path());
        claude.send("hi").unwrap();
        until(&events, |e| matches!(e, Event::TurnEnded { .. }));
        claude.stop();
        assert!(!logged_args(dir.path()).contains(&"--mcp-config".to_owned()));
        assert!(!dir.path().join("fake-claude.tool-search").exists());
    }
}

#[test]
fn h7s_server_goes_only_to_a_claude_that_takes_mcp_config() {
    let dir = tempfile::tempdir().unwrap();
    let launch = h7_backend::Launch {
        cwd: dir.path().to_path_buf(),
        mcp: Some(h7_server(&dir.path().join("t1.json"))),
        ..Default::default()
    };
    // fake-claude lists `--mcp-config` in its `--help`; a launch uses
    // only an answer already known.
    assert!(h7_claude::launch::takes_mcp_config(&fake_claude()));
    let kept = h7_claude::ClaudeBackend::new(fake_claude())
        .launch(&launch)
        .unwrap();
    assert!(kept.args().contains(&"--mcp-config".to_owned()));
    // A CLI that does not answer `--help` with it would refuse to start.
    let none = h7_claude::ClaudeBackend::new(dir.path().join("no-such-claude"))
        .launch(&launch)
        .unwrap();
    assert!(none.mcp.is_none());
    assert!(!none.args().contains(&"--mcp-config".to_owned()));
}

#[test]
fn a_claude_whose_help_lacks_mcp_config_gets_neither_flag_nor_env() {
    let dir = chat_dir("text.jsonl");
    let old = dir
        .path()
        .join(format!("old-claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(fake_claude(), &old).unwrap();
    std::fs::write(old.with_extension("no-mcp"), "").unwrap();
    // Wait until the copy runs (see `takes_mcp_config_soon`), so the probe
    // gets an answer: `--help` works but does not list the flag.
    let help = (0..20).find_map(|_| {
        let out = std::process::Command::new(&old).arg("--help").output();
        match out {
            Ok(out) if out.status.success() => {
                Some(String::from_utf8_lossy(&out.stdout).into_owned())
            }
            _ => {
                std::thread::sleep(Duration::from_millis(100));
                None
            }
        }
    });
    let help = help.expect("old-claude runs");
    assert!(help.contains("--resume") && !help.contains("--mcp-config"));
    let launch = h7_backend::Launch {
        cwd: dir.path().to_path_buf(),
        mcp: Some(h7_server(&dir.path().join("t1.json"))),
        ..Default::default()
    };
    // Known before the launch, so the launch keeps out H7's server because
    // of the answer, not because there is none yet.
    assert!(!h7_claude::launch::takes_mcp_config(&old));
    assert_eq!(h7_claude::launch::takes_mcp_config_now(&old), Some(false));
    let launch = h7_claude::ClaudeBackend::new(old).launch(&launch).unwrap();
    assert!(launch.mcp.is_none());
    assert!(!launch.args().contains(&"--mcp-config".to_owned()));
    // The CLI it starts sees neither.
    let (mut claude, events) = Claude::spawn(&launch).expect("spawn");
    claude.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    claude.stop();
    assert!(!logged_args(dir.path()).contains(&"--mcp-config".to_owned()));
    if std::env::var_os("ENABLE_TOOL_SEARCH").is_none() {
        assert!(!dir.path().join("fake-claude.tool-search").exists());
    }
}

#[test]
fn a_launch_never_waits_on_a_slow_help() {
    let dir = tempfile::tempdir().unwrap();
    let slow = dir
        .path()
        .join(format!("slow-claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(fake_claude(), &slow).unwrap();
    std::fs::write(slow.with_extension("help-delay"), "3000").unwrap();
    let launch = h7_backend::Launch {
        cwd: dir.path().to_path_buf(),
        mcp: Some(h7_server(&dir.path().join("t1.json"))),
        ..Default::default()
    };
    let backend = h7_claude::ClaudeBackend::new(&slow);
    // Not known yet: the launch goes without H7's server at once, and
    // the probe runs in the background.
    let started = std::time::Instant::now();
    let first = backend.launch(&launch).unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(first.mcp.is_none());
    // A later launch uses the probe's answer. A copy run right after it
    // was written can fail to start (see `takes_mcp_config_soon`), and a
    // launch then starts another probe.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let started = std::time::Instant::now();
        let later = backend.launch(&launch).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        if later.mcp.is_some() {
            assert!(later.args().contains(&"--mcp-config".to_owned()));
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the probe never answered"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// `takes_mcp_config`, asked a few times: a copy of fake-claude run right
/// after it was written can fail to start (`ETXTBSY` on Linux, while other
/// tests fork), and that gives no answer, so it is asked again.
fn takes_mcp_config_soon(program: &Path) -> bool {
    for _ in 0..20 {
        if h7_claude::launch::takes_mcp_config(program) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn a_claude_that_could_not_run_or_failed_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let later = dir
        .path()
        .join(format!("later-claude{}", std::env::consts::EXE_SUFFIX));
    // Not there yet: no answer, so nothing is kept.
    assert!(!h7_claude::launch::takes_mcp_config(&later));
    // Its `--help` lists the flag but exits 1: not an answer either.
    std::fs::copy(fake_claude(), &later).unwrap();
    let fails = later.with_extension("help-exit");
    std::fs::write(&fails, "1").unwrap();
    assert!(!h7_claude::launch::takes_mcp_config(&later));
    std::fs::remove_file(&fails).unwrap();
    assert!(takes_mcp_config_soon(&later));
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

#[test]
fn an_approval_also_stops_a_stalled_claude() {
    let dir = chat_dir("text.jsonl");
    std::fs::write(dir.path().join("fake-claude.stall"), "").unwrap();
    let (mut claude, events) = start(dir.path());
    // Fill the pipe with a reply. No further user input will arrive.
    let input = json!({"content":"x".repeat(1024 * 1024)});
    claude.approve("a", &input, Approval::Allow).unwrap();
    claude.set_stall_timeout(Duration::from_millis(500));
    std::thread::sleep(Duration::from_millis(1500));
    let error = claude
        .approve("b", &json!({}), Approval::Allow)
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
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

// Model:Complete's call: the same headless call with a system prompt and
// no cost cap, and what the answer cost.
#[test]
fn an_ask_answers_with_its_cost_and_times_out() {
    use h7_claude::complete::{Ask, AskError, ask};
    let dir = tempfile::tempdir().unwrap();
    let question = Ask {
        model: "opus".into(),
        prompt: "Name this chat.".into(),
        system: Some("One line.".into()),
        max_tokens: 30,
    };
    let long = Duration::from_secs(20);
    let reply = ask(&fake_claude(), dir.path(), &question, long).unwrap();
    assert_eq!(reply.text, "Fake answer");
    assert_eq!(reply.usage.cost_usd, Some(0.0001));
    let asked = headless_log(dir.path());
    assert_eq!(asked["system"], "One line.");
    // The model's own cap is never under the floor: past it the call
    // fails, so a small MaxTokens only cuts the text.
    assert_eq!(asked["max_output_tokens"], "4096");
    // Thinking the user's settings turn on must not spend that budget.
    assert_eq!(asked["max_thinking_tokens"], "0");
    let log = std::fs::read_to_string(dir.path().join("fake-claude.log")).unwrap();
    assert!(log.contains("--system-prompt-file"), "{log}");
    assert!(!log.contains("--max-budget-usd"), "{log}");
    // The file is gone once the call ends.
    let args: Vec<String> = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    let file = &args[args
        .iter()
        .position(|a| a == "--system-prompt-file")
        .unwrap()
        + 1];
    assert!(!Path::new(file).exists(), "{file}");

    // An error result still tells what it used.
    let control = dir.path().join("fake-claude.control.json");
    std::fs::write(&control, r#"{"complete_error":"overloaded"}"#).unwrap();
    let Err(AskError::Billed(why, used)) = ask(&fake_claude(), dir.path(), &question, long) else {
        panic!("not billed");
    };
    assert_eq!((why.as_str(), used.cost_usd), ("overloaded", Some(0.0)));
    std::fs::write(&control, r#"{"complete_hang":5}"#).unwrap();
    let short = Duration::from_secs(1);
    assert_eq!(
        ask(&fake_claude(), dir.path(), &question, short),
        Err(AskError::TimedOut(short))
    );
}

/// The last headless call's `{"prompt": ...}` line in `dir`'s log.
fn headless_log(dir: &Path) -> Value {
    let log = std::fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    (log.lines().rev())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v.get("prompt").is_some())
        .unwrap_or_else(|| panic!("{log}"))
}

// A multi-line system prompt reaches the CLI, also through a `claude.cmd`
// (an npm install on Windows), which cmd.exe runs: an argument there takes
// no line break and the whole line at most 8191 characters.
#[test]
fn an_ask_with_a_long_multi_line_system_prompt_reaches_a_cmd_claude() {
    use h7_claude::complete::{Ask, ask};
    let dir = tempfile::tempdir().unwrap();
    let program = if cfg!(windows) {
        let cmd = dir.path().join("claude.cmd");
        let line = format!("@\"{}\" %*\r\n", fake_claude().display());
        std::fs::write(&cmd, line).unwrap();
        cmd
    } else {
        fake_claude()
    };
    let system = format!("Name the chat.\r\nOne line.\n{}", "x".repeat(10_000));
    let question = Ask {
        model: "haiku".into(),
        prompt: "hi".into(),
        system: Some(system.clone()),
        max_tokens: 24,
    };
    let reply = ask(&program, dir.path(), &question, Duration::from_secs(20)).unwrap();
    assert_eq!(reply.text, "Fake answer");
    assert_eq!(headless_log(dir.path())["system"], system.as_str());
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
            .any(|e| matches!(e, Event::Notice { text, .. } if text.contains("elicitation"))),
        "{seen:?}"
    );
    claude.stop();
    let reply = &logged(dir.path())[1];
    assert_eq!(reply["type"], "control_response");
    assert_eq!(reply["response"]["subtype"], "error");
    assert_eq!(reply["response"]["request_id"], "req-1");
}

#[test]
fn all_control_replies_arrive_when_both_pipes_fill() {
    let dir = tempfile::tempdir().unwrap();
    // The fake emits every consecutive request before reading a single
    // reply. The first echoed id fills stdin, and the last request fills
    // stdout if the reader waits for space in the writer's queue.
    let mut ids = vec!["x".repeat(2 * 1024 * 1024)];
    ids.extend((1..=1030).map(|i| format!("req-{i}")));
    ids.push("y".repeat(2 * 1024 * 1024));
    let mut script = String::new();
    for id in &ids {
        let request = json!({"type":"control_request","request_id":id,
                             "request":{"subtype":"elicitation"}});
        script.push_str(&format!("{request}\n"));
    }
    script.push_str(r#"{"type":"result","subtype":"success","is_error":false}"#);
    std::fs::write(dir.path().join("fake-claude.jsonl"), script).unwrap();

    let (mut claude, events) = start(dir.path());
    claude.send("hi").unwrap();
    let seen = until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(
        seen.iter()
            .filter(|e| matches!(e, Event::Notice { .. }))
            .count(),
        ids.len()
    );
    claude.stop();
    let log = logged(dir.path());
    let replies: Vec<_> = log
        .iter()
        .filter(|l| l["type"] == "control_response")
        .collect();
    assert_eq!(replies.len(), ids.len());
    for (i, (reply, id)) in replies.iter().zip(ids).enumerate() {
        assert_eq!(reply["response"]["subtype"], "error");
        assert!(
            reply["response"]["request_id"] == id,
            "reply {i} out of order"
        );
    }
}

#[test]
fn interrupts_and_replies_keep_their_order_ahead_of_a_full_input_queue() {
    let dir = tempfile::tempdir().unwrap();
    // The first reply fills the pipe. Pause the fake before it starts
    // reading so the user messages stay queued until we release it.
    let script = [
        json!({"type":"control_request","request_id":"x".repeat(2 * 1024 * 1024),
               "request":{"subtype":"elicitation"}}),
        json!({"type":"control_request","request_id":"a",
               "request":{"subtype":"can_use_tool","tool_name":"Write"}}),
        json!({"type":"control_request","request_id":"b",
               "request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode"}}),
        json!({"type":"control_request","request_id":"q",
               "request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion"}}),
        json!({"type":"result","subtype":"success","is_error":false}),
    ];
    let lines: String = script.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.path().join("fake-claude.jsonl"), lines).unwrap();
    std::fs::write(
        dir.path().join("fake-claude.chaos.json"),
        r#"{"pause_after_lines":4}"#,
    )
    .unwrap();
    let (mut claude, events) = start(dir.path());
    claude.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::Question { .. }));
    for _ in 0..h7_claude::STDIN_QUEUE {
        claude.send("queued").unwrap();
    }
    claude.approve("a", &json!({}), Approval::Allow).unwrap();
    // A later approval must not overtake cancellation while the writer waits.
    claude.interrupt().unwrap();
    claude
        .approve_setting_mode("b", &json!({}), Approval::Allow, "default")
        .unwrap();
    claude.answer("q", &json!({}), &BTreeMap::new()).unwrap();
    claude.close();
    std::fs::write(dir.path().join("fake-claude.go"), "").unwrap();
    let seen = until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(matches!(seen.first(), Some(Event::TurnEnded { .. })));
    claude.stop();

    let log = logged(dir.path());
    assert_eq!(log[1]["response"]["subtype"], "error");
    assert_eq!(log[2]["response"]["request_id"], "a");
    assert_eq!(log[3]["type"], "control_request");
    assert_eq!(log[3]["request"]["subtype"], "interrupt");
    assert_eq!(log[4]["response"]["request_id"], "b");
    assert_eq!(log[5]["response"]["request_id"], "q");
    let queued = &log[6..6 + h7_claude::STDIN_QUEUE];
    assert!(queued.iter().all(|l| l["message"]["content"] == "queued"));
}
