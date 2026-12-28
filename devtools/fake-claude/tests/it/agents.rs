//! What tests that change a thread's agent need of both fakes: ids of
//! their own for new chats, failures on demand, and logs of what each
//! agent was sent. Each run gets all of its input at once and its output
//! is read once it exited.

#![allow(clippy::unwrap_used)]

use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Output};

use h7_backend::{Backend, Event, Launch, Limits};
use h7_backend_codex::CodexParser;
use h7_backend_contract::{EventBody, Lines, replay};
use serde_json::{Value, json};

const HANDOFF: &str = "<h7-handoff>\nUser: fail\nUser: die\n</h7-handoff>\n\n";

/// Runs the fake in `dir` on `input`, one JSON value per line.
fn run(dir: &Path, args: &[&str], input: &[Value]) -> Output {
    let text: String = input.iter().map(|line| format!("{line}\n")).collect();
    fs::write(dir.join("stdin"), text).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_fake-claude"));
    command
        .current_dir(dir)
        .env("CODEX_HOME", dir.join("codex-home"))
        // Else the fake would keep its chats there, as the real CLI does.
        .env_remove("CLAUDE_CONFIG_DIR")
        .args(args)
        .stdin(File::open(dir.join("stdin")).unwrap());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.output().unwrap()
}

/// The JSON lines of `bytes`.
fn parsed(bytes: &[u8]) -> Vec<Value> {
    let text = std::str::from_utf8(bytes).unwrap();
    (text.lines())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn log(dir: &Path, file: &str) -> Vec<Value> {
    parsed(&fs::read(dir.join(file)).unwrap())
}

fn control(dir: &Path, file: &str, value: Value) {
    fs::write(dir.join(file), value.to_string()).unwrap();
}

// ---- Codex ----

const CODEX_CONTROL: &str = "fake-codex.control.json";

fn start() -> Value {
    json!({"id":1, "method":"thread/start", "params":{"cwd":"/w"}})
}

fn resume(thread: &str) -> Value {
    json!({"id":1, "method":"thread/resume", "params":{"threadId":thread}})
}

fn turn(thread: &str, text: &str) -> Value {
    json!({"id":2, "method":"turn/start", "params":{
        "threadId":thread, "input":[{"type":"text", "text":text}]
    }})
}

fn codex(dir: &Path, input: &[Value]) -> Output {
    run(dir, &["app-server"], input)
}

/// The params of each `method` notification in `out`.
fn told(out: &Output, method: &str) -> Vec<Value> {
    (parsed(&out.stdout).into_iter())
        .filter(|line| line["method"] == method)
        .map(|line| line["params"].clone())
        .collect()
}

/// The status of each turn that ended.
fn statuses(out: &Output) -> Vec<Value> {
    (told(out, "turn/completed").iter())
        .map(|params| params["turn"]["status"].clone())
        .collect()
}

#[test]
fn each_new_codex_thread_has_its_own_id_and_a_resumed_one_keeps_its_id() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let opened = |request: Value| {
        let out = codex(dir, &[request]);
        assert!(out.status.success());
        parsed(&out.stdout)[0]["result"]["thread"]["id"].clone()
    };
    assert_eq!(opened(start()), "fake-codex-thread");
    assert_eq!(opened(start()), "fake-codex-thread-2");
    assert_eq!(opened(resume("fake-codex-thread")), "fake-codex-thread");
    // Neither a resumed thread nor a refused one counts.
    control(dir, CODEX_CONTROL, json!({"fail_start":"no"}));
    codex(dir, &[start()]);
    fs::remove_file(dir.join(CODEX_CONTROL)).unwrap();
    assert_eq!(opened(start()), "fake-codex-thread-3");
    // Another folder counts for itself.
    let other = tempfile::tempdir().unwrap();
    let out = codex(other.path(), &[start(), start()]);
    let ids: Vec<Value> = (parsed(&out.stdout).iter())
        .map(|line| line["result"]["thread"]["id"].clone())
        .collect();
    assert_eq!(ids, ["fake-codex-thread", "fake-codex-thread-2"]);
}

#[test]
fn every_codex_message_names_its_own_thread() {
    let dir = tempfile::tempdir().unwrap();
    let out = codex(
        dir.path(),
        &[
            resume("mine"),
            turn("mine", "hello"),
            turn("mine", "fail"),
            // In the folder: an accepted patch is written.
            turn("mine", r#"patch:["a"]"#),
            json!({"id":900, "result":{"decision":"accept"}}),
            turn("mine", "approve"),
            json!({"id":3, "method":"turn/interrupt", "params":{}}),
        ],
    );
    assert!(out.status.success());
    let lines = parsed(&out.stdout);
    let named: Vec<&Value> = (lines.iter())
        .filter(|line| line.get("method").is_some())
        .map(|line| &line["params"]["threadId"])
        .collect();
    // Four turns that start and end, and what is in them.
    assert!(named.len() > 8 + 6, "{lines:?}");
    assert!(named.iter().all(|id| **id == "mine"), "{lines:?}");
    assert_eq!(lines[0]["result"]["thread"]["id"], "mine");
    assert_eq!(
        statuses(&out),
        ["completed", "failed", "completed", "completed"]
    );
}

#[test]
fn a_codex_approval_answer_takes_effect_before_the_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let answer = |decision: &str| json!({"id":900, "result":{"decision":decision}});
    let out = codex(
        dir.path(),
        &[
            resume("t"),
            turn("t", "approve"),
            answer("accept"),
            turn("t", "approve"),
            answer("decline"),
            turn("t", r#"patch:["kept.rs"]"#),
            answer("acceptForSession"),
            turn("t", r#"patch:["dropped.rs"]"#),
            answer("cancel"),
            // Its folder is missing, so it cannot be written.
            turn("t", r#"patch:["missing/x.rs"]"#),
            answer("accept"),
        ],
    );
    assert!(out.status.success());
    let items: Vec<(Value, Value)> = (told(&out, "item/completed").iter())
        .map(|params| &params["item"])
        .filter(|item| item["type"] != "agentMessage")
        .map(|item| (item["id"].clone(), item["status"].clone()))
        .collect();
    assert_eq!(
        items,
        [
            (json!("command"), json!("completed")),
            (json!("command"), json!("declined")),
            (json!("patch"), json!("completed")),
            (json!("patch"), json!("declined")),
            (json!("patch"), json!("failed")),
        ]
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("kept.rs")).unwrap(),
        "new\n"
    );
    assert!(!dir.path().join("dropped.rs").exists());
    assert!(!dir.path().join("missing").exists());
    assert_eq!(statuses(&out), ["completed"; 5]);
}

#[test]
fn codex_spawn_runs_one_agent_on_its_own_thread_inside_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let out = codex(dir.path(), &[resume("t"), turn("t", "spawn")]);
    assert!(out.status.success());
    let child = "t-agent-turn-1";
    // (thread, method, tool or status) of every turn and collab message.
    let lines: Vec<(Value, Value, Value)> = (parsed(&out.stdout).into_iter())
        .filter_map(|line| {
            let params = &line["params"];
            let what = match line["method"].as_str()? {
                "turn/started" | "turn/completed" => params["turn"]["status"].clone(),
                "item/completed" if params["item"]["type"] == "collabAgentToolCall" => {
                    params["item"]["tool"].clone()
                }
                _ => return None,
            };
            Some((params["threadId"].clone(), line["method"].clone(), what))
        })
        .collect();
    let at = |thread: &str, method: &str, what: &str| (json!(thread), json!(method), json!(what));
    assert_eq!(
        lines,
        [
            at("t", "turn/started", "inProgress"),
            at("t", "item/completed", "spawnAgent"),
            at(child, "turn/started", "inProgress"),
            at(child, "turn/completed", "completed"),
            at("t", "item/completed", "closeAgent"),
            at("t", "turn/completed", "completed"),
        ]
    );
    let spawned = (told(&out, "item/completed").into_iter())
        .find(|params| params["item"]["tool"] == "spawnAgent")
        .unwrap();
    assert_eq!(spawned["item"]["receiverThreadIds"], json!([child]));
    let texts: Vec<(Value, Value)> = (told(&out, "item/completed").iter())
        .filter(|params| params["item"]["type"] == "agentMessage")
        .map(|params| (params["threadId"].clone(), params["item"]["text"].clone()))
        .collect();
    assert_eq!(
        texts,
        [
            (json!(child), json!("Agent echo: spawn")),
            (json!("t"), json!("Codex echo: spawn")),
        ]
    );
}

/// Codex 0.178's own `spawnAgent` session, recorded.
const RECORDED_COLLAB: &[u8] =
    include_bytes!("../../../../server/backends/codex/tests/fixtures/codex-0.178.0/collab.jsonl");

/// (whose, kind) of each finished event the real Codex parser makes of
/// `stdout`: `main`, `child` for the agent the turn spawned, or the id of
/// any other agent. Live events (deltas) and the texts' words differ
/// between runs, so only the kinds are kept.
fn collab_shape(stdout: &[u8]) -> Vec<(String, String)> {
    let mut parser = Lines::new(CodexParser::new(Some("t".into()), 0));
    let events = replay(&mut parser, stdout, 64);
    let spawned = events.iter().find_map(|e| match &e.body {
        EventBody::SubagentSpawned { id, .. } => Some(id.0.clone()),
        _ => None,
    });
    (events.into_iter())
        .filter(|e| !matches!(e.body, EventBody::TextDelta { .. }))
        .map(|e| {
            let whose = match e.agent {
                None => "main".to_string(),
                Some(id) if Some(&id.0) == spawned.as_ref() => "child".to_string(),
                Some(id) => id.0,
            };
            let kind = serde_json::to_value(&e.body).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string();
            (whose, kind)
        })
        .collect()
}

#[test]
fn codex_spawn_parses_like_a_recorded_codex_collaboration() {
    let dir = tempfile::tempdir().unwrap();
    let out = codex(dir.path(), &[resume("t"), turn("t", "spawn")]);
    assert!(out.status.success());
    let want: Vec<(String, String)> = [
        ("main", "turn_started"),
        ("main", "tool_call"),
        ("main", "tool_result"),
        ("main", "subagent_spawned"),
        ("child", "turn_started"),
        ("child", "text"),
        ("child", "turn_ended"),
        ("main", "tool_call"),
        ("main", "tool_result"),
        ("main", "subagent_finished"),
        ("main", "text"),
        ("main", "turn_ended"),
    ]
    .iter()
    .map(|(whose, kind)| (whose.to_string(), kind.to_string()))
    .collect();
    for (source, stdout) in [
        ("recorded codex 0.178", RECORDED_COLLAB),
        ("fake", out.stdout.as_slice()),
    ] {
        assert_eq!(collab_shape(stdout), want, "{source}");
    }
}

#[test]
fn codex_logs_the_environment_it_was_asked_to() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("fake-claude.log-env"),
        "CODEX_HOME\nNOT_SET_HERE\n",
    )
    .unwrap();
    codex(dir.path(), &[start()]);
    let first = &log(dir.path(), "fake-codex.log")[0];
    let home = dir.path().join("codex-home");
    assert_eq!(first["env"]["CODEX_HOME"], json!(home.to_string_lossy()));
    assert_eq!(first["env"]["NOT_SET_HERE"], Value::Null);
}

#[test]
fn codex_can_refuse_to_start_or_to_resume() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    control(dir, CODEX_CONTROL, json!({"fail_start":"no new thread"}));
    let out = codex(dir, &[start(), resume("a")]);
    assert!(out.status.success());
    let lines = parsed(&out.stdout);
    assert_eq!(lines[0]["error"]["message"], "no new thread");
    assert!(lines[0].get("result").is_none());
    assert_eq!(lines[1]["result"]["thread"]["id"], "a");
    control(dir, CODEX_CONTROL, json!({"fail_resume":"no such thread"}));
    let lines = parsed(&codex(dir, &[resume("a"), start()]).stdout);
    assert_eq!(lines[0]["error"]["message"], "no such thread");
    assert_eq!(lines[1]["result"]["thread"]["id"], "fake-codex-thread");
}

#[test]
fn codex_can_die_before_and_after_its_thread_starts() {
    for request in [start(), resume("a")] {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let input = [request, turn("a", "hello")];
        control(dir, CODEX_CONTROL, json!({"exit_before_start":true}));
        let out = codex(dir, &input);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("before the thread starts"));
        control(dir, CODEX_CONTROL, json!({"exit_after_start":true}));
        let out = codex(dir, &input);
        assert_eq!(out.status.code(), Some(1));
        let lines = parsed(&out.stdout);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0]["result"]["thread"]["id"].is_string());
    }
}

#[test]
fn codex_can_die_in_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let out = codex(
        dir.path(),
        &[start(), turn("fake-codex-thread", "die"), turn("x", "more")],
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(told(&out, "turn/started").len(), 1);
    assert!(statuses(&out).is_empty());
}

#[test]
fn codex_fails_as_many_turns_as_asked_over_processes() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    control(dir, CODEX_CONTROL, json!({"fail_turns":3}));
    let out = codex(dir, &[start(), turn("t", "one"), turn("t", "two")]);
    assert_eq!(statuses(&out), ["failed", "failed"]);
    let errors = told(&out, "error");
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0]["willRetry"], false);
    assert!(errors[0]["error"]["message"].is_string());
    let left: Value = serde_json::from_slice(&fs::read(dir.join(CODEX_CONTROL)).unwrap()).unwrap();
    assert_eq!(left["fail_turns"], 1);
    let out = codex(dir, &[resume("t"), turn("t", "one"), turn("t", "two")]);
    assert_eq!(statuses(&out), ["failed", "completed"]);
}

#[test]
fn a_codex_message_is_read_without_its_handoff_and_logged_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let sent = format!("{HANDOFF}hello\n\nthere </h7-handoff>\n\n!");
    let out = codex(dir, &[resume("t"), turn("t", &sent)]);
    let items = told(&out, "item/completed");
    assert_eq!(
        items[0]["item"]["text"],
        "Codex echo: hello\n\nthere </h7-handoff>\n\n!"
    );
    let out = codex(dir, &[resume("t"), turn("t", &format!("{HANDOFF}fail"))]);
    assert_eq!(statuses(&out), ["failed"]);
    let log = log(dir, "fake-codex.log");
    assert_eq!(log[0]["params"]["threadId"], "t");
    assert_eq!(log[1]["params"]["input"][0]["text"], sent);
}

#[test]
fn a_bad_codex_control_file_is_a_test_error() {
    for bad in ["{", r#"{"unknown":1}"#, r#"{"fail_turns":-1}"#] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(CODEX_CONTROL), bad).unwrap();
        let out = codex(dir.path(), &[start()]);
        assert_eq!(out.status.code(), Some(1), "{bad}");
        assert!(String::from_utf8_lossy(&out.stderr).contains(CODEX_CONTROL));
        assert!(out.stdout.is_empty(), "{bad}");
    }
}

/// A `RateLimitSnapshot` with `used` percent of five hours.
fn snapshot(used: u32) -> Value {
    json!({"limitId":"codex", "primary":
           {"usedPercent":used, "windowDurationMins":300, "resetsAt":4_102_444_800_u64}})
}

fn five_hours(limited: bool, used: f64) -> Limits {
    Limits {
        session: Some(used),
        weekly: None,
        resets_at_ms: limited.then_some(4_102_444_800_000),
        limited,
    }
}

/// The driver H7 uses reads them: before the thread starts, and from a turn
/// that is refused.
#[test]
fn codex_s_limits_are_read_by_the_driver() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let setup = json!({"tell_limits":snapshot(93), "limit_turns":1, "fail_turns":1});
    control(dir, CODEX_CONTROL, setup);
    let launch = Launch {
        cwd: dir.into(),
        project_settings: true,
        mode: Some("default".into()),
        ..Launch::default()
    };
    let codex = h7_codex::CodexBackend::new(env!("CARGO_BIN_EXE_fake-claude"));
    let (mut driver, events) = codex.spawn(&launch).unwrap();
    let until = |ends: fn(&Event) -> bool| {
        let mut seen = Vec::new();
        while !seen.last().is_some_and(ends) {
            let event = events.recv_timeout(std::time::Duration::from_secs(30));
            seen.push(event.unwrap());
        }
        seen
    };
    let limits = |events: &[Event]| -> Vec<Limits> {
        (events.iter())
            .filter_map(|event| match event {
                Event::Limits(limit) => Some(limit.clone()),
                _ => None,
            })
            .collect()
    };
    let mut seen = until(|event| matches!(event, Event::Started { .. }));
    let ended = |event: &Event| matches!(event, Event::TurnEnded { .. });
    driver.send("one", &[]).unwrap();
    seen.extend(until(ended));
    // The first may come just before or after `Started`.
    assert_eq!(
        limits(&seen),
        [five_hours(false, 0.93), five_hours(true, 0.93)]
    );
    // Another failure says nothing about the limit; an answer clears it.
    driver.send("two", &[]).unwrap();
    assert_eq!(limits(&until(ended)), []);
    driver.send("three", &[]).unwrap();
    let answered = until(ended);
    assert_eq!(limits(&answered), [five_hours(false, 0.93)]);
}

/// One `account/rateLimits/read` with `usage` in the control file.
fn read_usage(usage: Value) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    control(dir.path(), CODEX_CONTROL, json!({"usage":usage}));
    let ask = json!({"id":7, "method":"account/rateLimits/read", "params":null});
    let out = codex(dir.path(), &[ask]);
    assert!(out.status.success());
    parsed(&out.stdout)
}

#[test]
fn codex_answers_for_its_usage_as_told() {
    let fine = read_usage(json!("fine"));
    assert_eq!(fine[0]["id"], 7);
    assert_eq!(fine[0]["result"]["ordinaryUsageAllowed"], true);
    let used_up = read_usage(json!("used_up"));
    let used = &used_up[0]["result"]["rateLimits"]["primary"]["usedPercent"];
    assert_eq!(*used, 100);
    assert_eq!(used_up[0]["result"]["ordinaryUsageAllowed"], false);
    for usage in [json!("signed_out"), json!("missing"), json!({"error":"no"})] {
        let answer = read_usage(usage.clone());
        assert!(answer[0]["error"]["message"].is_string(), "{usage}");
        assert!(answer[0].get("result").is_none(), "{usage}");
    }
    let own = json!({"rateLimits":snapshot(50)});
    assert_eq!(read_usage(json!({"result":own}))[0]["result"], own);
    assert!(read_usage(json!("slow")).is_empty());
}

// ---- Claude ----

const CLAUDE_CONTROL: &str = "fake-claude.control.json";

/// A folder with a script of `turns` turns that all answer "done".
fn claude_folder(turns: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let turn = [
        json!({"type":"system", "subtype":"init", "session_id":"recorded"}),
        json!({"type":"assistant", "message":{"content":[{"type":"text", "text":"done"}]}}),
        json!({"type":"result", "is_error":false, "total_cost_usd":0.5}),
    ];
    let script: String = turn.iter().map(|line| format!("{line}\n")).collect();
    fs::write(dir.path().join("fake-claude.jsonl"), script.repeat(turns)).unwrap();
    dir
}

/// The limits H7's parser reads in what the fake wrote.
fn claude_limits(out: &Output) -> Vec<Limits> {
    let mut parser = h7_claude::Parser::default();
    (std::str::from_utf8(&out.stdout).unwrap().lines())
        .flat_map(|line| parser.line(line))
        .filter_map(|event| match event {
            Event::Limits(limit) => Some(limit),
            _ => None,
        })
        .collect()
}

#[test]
fn claude_s_limits_are_read_by_the_parser() {
    let folder = claude_folder(3);
    let dir = folder.path();
    let near = json!({"status":"allowed_warning", "utilization":0.91,
                      "rateLimitType":"five_hour", "resetsAt":4_102_444_800_u64});
    control(dir, CLAUDE_CONTROL, json!({"rate_limit":near}));
    // Told in both turns, after `init`; news once.
    let out = run(dir, &[], &[user("one"), user("two")]);
    let lines = parsed(&out.stdout);
    let kinds: Vec<&Value> = lines.iter().map(|line| &line["type"]).collect();
    let turn = ["system", "rate_limit_event", "assistant", "result"];
    assert_eq!(kinds, [turn, turn].concat());
    assert_eq!(claude_limits(&out), [five_hours(false, 0.91)]);
    control(dir, CLAUDE_CONTROL, json!({"limit_turns":1}));
    let out = run(dir, &[], &[user("one")]);
    assert_eq!(claude_limits(&out), [five_hours(true, 1.0)]);
}

fn user(text: &str) -> Value {
    json!({"type":"user", "message":{"role":"user", "content":text}})
}

/// The chat id the `init` line reports.
fn chat_id(dir: &Path, args: &[&str]) -> Value {
    let out = run(dir, args, &[user("hello")]);
    assert!(out.status.success());
    parsed(&out.stdout)[0]["session_id"].clone()
}

#[test]
fn claude_reports_the_scripts_chat_id_unless_told_otherwise() {
    let folder = claude_folder(1);
    let dir = folder.path();
    assert_eq!(chat_id(dir, &[]), "recorded");
    assert_eq!(chat_id(dir, &["--resume", "a"]), "recorded");
    assert_eq!(chat_id(dir, &["--resume", "a", "--fork-session"]), "a-fork");
    control(dir, CLAUDE_CONTROL, json!({"chat_ids":true}));
    assert_eq!(chat_id(dir, &[]), "fake-claude-chat");
    assert_eq!(chat_id(dir, &["--resume", "a"]), "a");
    assert_eq!(chat_id(dir, &[]), "fake-claude-chat-2");
    assert_eq!(chat_id(dir, &["--resume", "a", "--fork-session"]), "a-fork");
}

#[test]
fn claude_ends_as_many_turns_at_a_usage_limit_as_asked() {
    let folder = claude_folder(1);
    let dir = folder.path();
    let setup = json!({"chat_ids":true, "limit_turns":2, "models":{"a":"b"}});
    control(dir, CLAUDE_CONTROL, setup);
    let input = [user("one")];
    let first = parsed(&run(dir, &[], &input).stdout);
    let kinds: Vec<&Value> = first.iter().map(|line| &line["type"]).collect();
    assert_eq!(kinds, ["system", "rate_limit_event", "assistant", "result"]);
    assert_eq!(first[1]["rate_limit_info"]["status"], "rejected");
    assert!(first[1]["rate_limit_info"]["resetsAt"].is_u64());
    assert_eq!(first[2]["message"]["model"], "<synthetic>");
    assert_eq!(first[3]["is_error"], true);
    let text = "You've hit your limit \u{b7} resets Jan 29 at 1pm (Europe/Berlin)";
    assert_eq!(first[2]["message"]["content"][0]["text"], text);
    assert_eq!(first[3]["result"], text);
    let named = first
        .iter()
        .all(|line| line["session_id"] == "fake-claude-chat");
    assert!(named, "{first:?}");
    // The second one, in another process; then the script's turn.
    let second = parsed(&run(dir, &[], &[user("two"), user("three")]).stdout);
    assert_eq!(second[3]["is_error"], true);
    assert_eq!(second[4]["type"], "system");
    assert_eq!(second[6]["is_error"], false);
    assert_eq!(second.len(), 7);
    // The rest of the file is as it was.
    let left: Value = serde_json::from_slice(&fs::read(dir.join(CLAUDE_CONTROL)).unwrap()).unwrap();
    assert_eq!(
        left,
        json!({"chat_ids":true, "limit_turns":0, "models":{"a":"b"}})
    );
}

#[test]
fn a_limit_can_come_after_the_script_with_its_own_words() {
    let folder = claude_folder(1);
    let dir = folder.path();
    // The first turn is the script's: the limit is asked for while it runs.
    fs::write(
        dir.join("fake-claude.chaos.json"),
        r#"{"pause_after_lines":2}"#,
    )
    .unwrap();
    let out = std::thread::scope(|scope| {
        let fake = scope.spawn(|| run(dir, &[], &[user("one"), user("two"), user("three")]));
        while !dir.join("fake-claude.reached").exists() {
            assert!(!fake.is_finished(), "exited before the pause");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        control(
            dir,
            CLAUDE_CONTROL,
            json!({"limit_turns":1, "limit_message":"no more", "limit_info":{"resetsAt":7}}),
        );
        fs::write(dir.join("fake-claude.go"), "").unwrap();
        fake.join().unwrap()
    });
    assert!(out.status.success());
    let lines = parsed(&out.stdout);
    // No second `init`, and no answer to the third message.
    assert_eq!(lines.len(), 3 + 3, "{lines:?}");
    assert_eq!(lines[3]["rate_limit_info"]["resetsAt"], 7);
    assert_eq!(lines[3]["rate_limit_info"]["status"], "rejected");
    assert_eq!(lines[5]["result"], "no more");
    assert_eq!(lines[5]["session_id"], "recorded");
    // The total of the process does not go down.
    assert_eq!(lines[5]["total_cost_usd"], 0.5);
}

#[test]
fn claude_s_log_has_the_chat_it_resumed_and_the_whole_text() {
    let folder = claude_folder(1);
    let dir = folder.path();
    let sent = format!("{HANDOFF}hello");
    run(dir, &["--resume", "a"], &[user(&sent)]);
    let log = log(dir, "fake-claude.log");
    assert_eq!(log[0], json!(["--resume", "a"]));
    assert_eq!(log[1]["message"]["content"], sent);
    assert_eq!(log[2], "exit");
}
