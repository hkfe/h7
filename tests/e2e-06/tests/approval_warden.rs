//! Scenario: a tool call with an approval prompt, decided by the merged
//! Warden pieces. `fake-claude app-server` (the Codex fake) runs in a chat
//! folder under a throwaway H7 home; its stdout goes through `CodexParser`,
//! each approval it asks for is decided by a test-local `decide()` (an
//! `h7_warden::Jail` rooted at the chat folder plus `MemoryBudgets`), and
//! the answer goes back through the contract's JSON-RPC encoder. The fake's
//! log and stdout then show whether the decision took effect.
//!
//! TODO(PENDING 'approval through WardenGate/PromptBook'): once Plan 4 Task
//! 12 (`WardenGate`) and Plan 8 Task 6 (statetree `PromptBook`) merge, put
//! the approval through `WardenGate` and the prompt through `PromptBook`,
//! and drop the test-local `decide()`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_backend_acp::{AcpParser, map};
use h7_backend_codex::{CodexParser, Prompt};
use h7_backend_contract::rpc::{self, RpcId};
use h7_backend_contract::{BackendEvent, EventBody, Lines, StreamParser, TurnStatus};
use h7_e2e::{Home, fake_claude, require};
use h7_warden::{
    BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge, Jail, JailError, MemoryBudgets, Refusal,
    SecretName, SecretValue, Vault,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines as ReadLines};
use tokio::process::{Child, ChildStdin, ChildStdout};

const SCENARIO: &str = "approval-warden";
/// Tool calls one chat may make.
const CAP: u64 = 2;
/// The test's clock (unix ms): budgets never see the wall clock.
const NOW_MS: u64 = 1_000;
/// How long the fake gets for each line.
const LINE_WAIT: Duration = Duration::from_secs(30);

// ---- the test-local Warden ----

/// Why `decide()` refused, with the Jail's own error when the Jail did.
#[derive(Debug)]
struct Denied {
    refusal: Refusal,
    jail: Option<JailError>,
}

/// What `WardenGate` will do for an approval until it lands: every path the
/// call names must resolve inside the jail, then the call is charged.
/// `MemoryBudgets` counts tokens, children and wall-clock, not calls, so
/// each admitted call records one unit against a token cap of [`CAP`].
struct Warden {
    jail: Jail,
    budgets: MemoryBudgets,
    chain: [BudgetLevel; 1],
}

impl Warden {
    fn new(root: &Path) -> Warden {
        Warden {
            jail: Jail::new(root).unwrap(),
            budgets: MemoryBudgets::new(),
            chain: [BudgetLevel {
                key: BudgetKey([7; 32]),
                caps: BudgetCaps {
                    tokens: Some(CAP),
                    ..BudgetCaps::default()
                },
                expires_ms: u64::MAX,
            }],
        }
    }

    /// Allows `tool` with `input`, or says why not. `cwd`: the folder the
    /// agent runs in, which relative paths are taken from.
    fn decide(&self, cwd: &Path, tool: &str, input: &Value) -> Result<(), Denied> {
        for path in paths(tool, input) {
            let path = cwd.join(path);
            if let Err(error) = self.jail.resolve(&path) {
                return Err(Denied {
                    refusal: Refusal::PathOutsideWorkspace(path.display().to_string()),
                    jail: Some(error),
                });
            }
        }
        self.budgets
            .admit(&self.chain, Charge::Use, NOW_MS)
            .map_err(|refusal| Denied {
                refusal,
                jail: None,
            })?;
        self.budgets.record_tokens(&self.chain, 1);
        Ok(())
    }

    fn calls(&self) -> u64 {
        self.budgets.tokens_used(&self.chain[0].key)
    }
}

/// The paths an approval's input names: a command's folder, a patch's
/// files, an edit's or a read's file.
fn paths(tool: &str, input: &Value) -> Vec<String> {
    let mut out: Vec<String> = ["cwd", "file_path", "path"]
        .iter()
        .filter_map(|key| input[*key].as_str().map(String::from))
        .collect();
    if tool == "Patch" {
        let changes = input["changes"].as_array().into_iter().flatten();
        out.extend(changes.filter_map(|c| c["path"].as_str().map(String::from)));
    }
    out
}

// ---- driving the Codex fake ----

/// One decision `drive` made.
#[derive(Debug)]
struct Decided {
    tool: String,
    result: Result<(), Denied>,
}

/// One `fake-claude app-server` in a chat folder, read through
/// `CodexParser`. Everything the test sends or keeps is in `recorded`.
struct Codex {
    dir: PathBuf,
    child: Child,
    stdin: ChildStdin,
    stdout: ReadLines<BufReader<ChildStdout>>,
    parser: Lines<CodexParser>,
    thread: String,
    next_id: i64,
    /// Lines the fake wrote, as JSON.
    told: Vec<Value>,
    /// Every string the test records: lines it sent and the events'
    /// debug text.
    recorded: Vec<String>,
}

fn command(bin: &Path, dir: &Path, codex_home: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(bin);
    command
        .arg("app-server")
        .current_dir(dir)
        .env("CODEX_HOME", codex_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

impl Codex {
    async fn start(command: std::process::Command, dir: &Path) -> Codex {
        let mut command = tokio::process::Command::from(command);
        command.kill_on_drop(true);
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut codex = Codex {
            dir: dir.to_path_buf(),
            child,
            stdin,
            stdout,
            parser: Lines::new(CodexParser::new(None, 0)),
            thread: String::new(),
            next_id: 1,
            told: Vec::new(),
            recorded: Vec::new(),
        };
        codex.call("initialize", json!({})).await;
        let started = codex
            .call("thread/start", json!({"cwd": dir, "sandbox": "read-only"}))
            .await;
        codex.thread = started["result"]["thread"]["id"].as_str().unwrap().into();
        assert_eq!(
            codex.parser.handler().thread_id(),
            Some(codex.thread.as_str())
        );
        codex
    }

    async fn send(&mut self, line: String) {
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.write_all(b"\n").await.unwrap();
        self.stdin.flush().await.unwrap();
        self.recorded.push(line);
    }

    /// The fake's next line, parsed and fed to the parser.
    async fn read(&mut self) -> (Value, Vec<BackendEvent>) {
        let line = tokio::time::timeout(LINE_WAIT, self.stdout.next_line())
            .await
            .expect("the fake went quiet")
            .unwrap()
            .expect("the fake closed its stdout");
        let value: Value = serde_json::from_str(&line).unwrap();
        self.told.push(value.clone());
        let events = self.parser.feed(format!("{line}\n").as_bytes());
        self.recorded
            .extend(events.iter().map(|e| format!("{e:?}")));
        (value, events)
    }

    /// Sends request `method` and waits for its reply.
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({"id": id, "method": method, "params": params});
        self.send(request.to_string()).await;
        loop {
            let (value, _) = self.read().await;
            if value["id"] == id && value.get("method").is_none() {
                return value;
            }
        }
    }

    /// Runs one turn of `text`; each approval asked is decided by
    /// `warden` and answered. The turn's events, and the decisions.
    async fn turn(&mut self, text: &str, warden: &Warden) -> (Vec<EventBody>, Vec<Decided>) {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({"id": id, "method": "turn/start", "params": {
            "threadId": self.thread, "input": [{"type": "text", "text": text}]
        }});
        self.send(request.to_string()).await;
        let mut bodies = Vec::new();
        let mut decided = Vec::new();
        loop {
            let (_, events) = self.read().await;
            for reply in self.parser.take_replies() {
                self.send(reply).await;
            }
            let mut ended = false;
            for event in events {
                assert!(event.agent.is_none(), "{event:?}");
                if let EventBody::ApprovalNeeded {
                    request_id,
                    tool,
                    input,
                    ..
                } = &event.body
                {
                    let decision = self.answer(request_id, tool, input, warden).await;
                    decided.push(decision);
                }
                ended |= matches!(event.body, EventBody::TurnEnded { .. });
                bodies.push(event.body);
            }
            if ended {
                return (bodies, decided);
            }
        }
    }

    async fn answer(
        &mut self,
        request_id: &str,
        tool: &str,
        input: &Value,
        warden: &Warden,
    ) -> Decided {
        let mapper = self.parser.handler().mapper();
        let (id, prompt) = mapper.pending(request_id).expect("the parser keeps it");
        assert!(matches!(prompt, Prompt::Decision), "{prompt:?}");
        let id = id.clone();
        let result = warden.decide(&self.dir, tool, input);
        let decision = if result.is_ok() { "accept" } else { "decline" };
        let reply = rpc::response(&id, json!({"decision": decision}), false);
        self.parser.handler_mut().mapper_mut().answered(request_id);
        assert!(self.parser.handler().mapper().pending(request_id).is_none());
        self.send(reply).await;
        Decided {
            tool: tool.into(),
            result,
        }
    }

    /// Closes stdin and waits for the fake to exit.
    async fn close(mut self) -> (Vec<Value>, Vec<String>) {
        drop(self.stdin);
        let status = tokio::time::timeout(LINE_WAIT, self.child.wait())
            .await
            .expect("the fake did not exit")
            .unwrap();
        assert!(status.success(), "{status:?}");
        while let Ok(Some(line)) = self.stdout.next_line().await {
            self.told.push(serde_json::from_str(&line).unwrap());
        }
        (self.told, self.recorded)
    }
}

/// The `fake-codex.log` lines, parsed.
fn logged(dir: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The decisions the fake was sent, in order.
fn answers_logged(dir: &Path) -> Vec<Value> {
    (logged(dir).into_iter())
        .filter(|line| line["id"] == 900 && line.get("method").is_none())
        .map(|line| line["result"]["decision"].clone())
        .collect()
}

/// The status of each non-message item the fake completed, by its id.
fn items_completed(told: &[Value]) -> Vec<(String, String)> {
    (told.iter())
        .filter(|line| line["method"] == "item/completed")
        .map(|line| &line["params"]["item"])
        .filter(|item| item["type"] != "agentMessage")
        .map(|item| {
            let field = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
            (field("id"), field("status"))
        })
        .collect()
}

/// The tool results of `bodies`: id and whether it failed.
fn results(bodies: &[EventBody]) -> Vec<(String, bool)> {
    (bodies.iter())
        .filter_map(|body| match body {
            EventBody::ToolResult { id, is_error, .. } => Some((id.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

fn ended_completed(bodies: &[EventBody]) -> bool {
    matches!(
        bodies.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Completed,
            ..
        })
    )
}

/// A chat folder and a folder outside it, under one home.
fn folders(home: &Home) -> (PathBuf, PathBuf) {
    let chat = home.chat("chat").unwrap();
    let outside = home.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    (chat, outside)
}

async fn codex_in(chat: &Path, home: &Home, bin: &Path) -> Codex {
    let codex_home = home.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    Codex::start(command(bin, chat, &codex_home), chat).await
}

// ---- (a) a command approval ----

#[tokio::test]
async fn an_allowed_command_runs_and_completes_the_turn() {
    let bin = require!(SCENARIO, fake_claude());
    let home = Home::new().unwrap();
    let (chat, _) = folders(&home);
    let warden = Warden::new(&chat);
    let mut codex = codex_in(&chat, &home, &bin).await;

    let (bodies, decided) = codex.turn("approve", &warden).await;
    assert_eq!(decided.len(), 1, "{decided:?}");
    assert_eq!(decided[0].tool, "Bash");
    assert!(decided[0].result.is_ok(), "{decided:?}");
    assert_eq!(warden.calls(), 1);
    assert_eq!(results(&bodies), [("command".to_owned(), false)]);
    assert!(ended_completed(&bodies), "{bodies:?}");
    let (told, _) = codex.close().await;

    assert_eq!(answers_logged(&chat), [json!("accept")]);
    assert_eq!(
        items_completed(&told),
        [("command".to_owned(), "completed".to_owned())]
    );
}

#[tokio::test]
async fn a_command_outside_the_jail_is_declined_and_ends_its_item_as_declined() {
    let bin = require!(SCENARIO, fake_claude());
    let home = Home::new().unwrap();
    let (chat, outside) = folders(&home);
    // Jailed elsewhere: the command's folder (the chat's) is outside.
    let warden = Warden::new(&outside);
    let mut codex = codex_in(&chat, &home, &bin).await;

    let (bodies, decided) = codex.turn("approve", &warden).await;
    assert_eq!(decided.len(), 1, "{decided:?}");
    let denied = decided[0].result.as_ref().unwrap_err();
    assert_eq!(denied.refusal.code(), "h7/path_outside_workspace");
    assert!(
        matches!(denied.jail, Some(JailError::Outside(_))),
        "{denied:?}"
    );
    // A refusal charges nothing.
    assert_eq!(warden.calls(), 0);
    assert_eq!(results(&bodies), [("command".to_owned(), true)]);
    // Codex goes on after a declined call: the turn still completes.
    assert!(ended_completed(&bodies), "{bodies:?}");
    let (told, _) = codex.close().await;

    assert_eq!(answers_logged(&chat), [json!("decline")]);
    assert_eq!(
        items_completed(&told),
        [("command".to_owned(), "declined".to_owned())]
    );
}

// ---- (b) patches inside and outside the jail ----

#[tokio::test]
async fn a_patch_inside_the_chat_is_written_and_one_outside_never_is() {
    let bin = require!(SCENARIO, fake_claude());
    let home = Home::new().unwrap();
    let (chat, outside) = folders(&home);
    let warden = Warden::new(&chat);
    let mut codex = codex_in(&chat, &home, &bin).await;
    let inside = chat.join("in.rs");
    let escaped = outside.join("x.rs");

    let patch = |path: &Path| format!("patch:{}", json!([path]));
    let (bodies, decided) = codex.turn(&patch(&inside), &warden).await;
    assert_eq!(decided.len(), 1, "{decided:?}");
    assert_eq!(decided[0].tool, "Patch");
    assert!(decided[0].result.is_ok(), "{decided:?}");
    assert_eq!(results(&bodies), [("patch".to_owned(), false)]);
    assert_eq!(std::fs::read_to_string(&inside).unwrap(), "new\n");

    let (bodies, decided) = codex.turn(&patch(&escaped), &warden).await;
    assert_eq!(decided.len(), 1, "{decided:?}");
    let denied = decided[0].result.as_ref().unwrap_err();
    assert_eq!(denied.refusal.code(), "h7/path_outside_workspace");
    assert!(
        matches!(&denied.jail, Some(JailError::Outside(path)) if Path::new(path) == escaped),
        "{denied:?}"
    );
    assert_eq!(results(&bodies), [("patch".to_owned(), true)]);
    assert!(ended_completed(&bodies), "{bodies:?}");
    let (told, _) = codex.close().await;

    assert!(!escaped.exists());
    assert_eq!(answers_logged(&chat), [json!("accept"), json!("decline")]);
    assert_eq!(
        items_completed(&told),
        [
            ("patch".to_owned(), "completed".to_owned()),
            ("patch".to_owned(), "declined".to_owned()),
        ]
    );
    assert_eq!(warden.calls(), 1);
}

#[tokio::test]
async fn a_patch_that_climbs_out_with_dot_dots_is_refused() {
    let bin = require!(SCENARIO, fake_claude());
    let home = Home::new().unwrap();
    let (chat, outside) = folders(&home);
    let warden = Warden::new(&chat);
    let mut codex = codex_in(&chat, &home, &bin).await;
    // Spelled from inside the chat, landing in `outside`.
    let climbing = chat.join("..").join("outside").join("y.rs");

    let text = format!("patch:{}", json!([climbing]));
    let (_, decided) = codex.turn(&text, &warden).await;
    let denied = decided[0].result.as_ref().unwrap_err();
    assert_eq!(denied.refusal.code(), "h7/path_outside_workspace");
    codex.close().await;
    assert!(!outside.join("y.rs").exists());
    assert_eq!(answers_logged(&chat), [json!("decline")]);
}

// ---- (c) the budget ----

#[tokio::test]
async fn the_third_tool_call_is_refused_by_the_budget() {
    let bin = require!(SCENARIO, fake_claude());
    let home = Home::new().unwrap();
    let (chat, _) = folders(&home);
    let warden = Warden::new(&chat);
    let mut codex = codex_in(&chat, &home, &bin).await;

    let mut all = Vec::new();
    for _ in 0..3 {
        let (bodies, decided) = codex.turn("approve", &warden).await;
        assert!(ended_completed(&bodies), "{bodies:?}");
        all.extend(decided);
    }
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all[0].result.is_ok() && all[1].result.is_ok(), "{all:?}");
    let denied = all[2].result.as_ref().unwrap_err();
    assert_eq!(denied.refusal.code(), "h7/budget_tokens");
    assert!(denied.jail.is_none());
    assert!(Refusal::CODES.contains(&denied.refusal.code()));
    assert_eq!(warden.calls(), CAP);
    let (told, _) = codex.close().await;

    assert_eq!(
        answers_logged(&chat),
        [json!("accept"), json!("accept"), json!("decline")]
    );
    let statuses: Vec<String> = items_completed(&told).into_iter().map(|i| i.1).collect();
    assert_eq!(statuses, ["completed", "completed", "declined"]);
}

// ---- (d) a secret reaches the process and nothing else ----

/// A secret no source file holds: made from the clock and the pid.
fn fresh_secret() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("e2e-{nanos:x}-{:x}-zq", std::process::id())
}

fn write_vault(home: &Home, name: &str, value: &str) -> PathBuf {
    let path = home.path().join("secrets.toml");
    std::fs::write(&path, format!("[secrets]\n{name} = \"{value}\"\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

#[tokio::test]
async fn a_vault_secret_reaches_the_process_and_no_event_or_record() {
    let bin = require!(SCENARIO, fake_claude());
    let home = Home::new().unwrap();
    let (chat, _) = folders(&home);
    let secret = fresh_secret();
    let vault = Vault::load(&write_vault(&home, "E2E_TOKEN", &secret)).unwrap();
    let name = SecretName::new("E2E_TOKEN").unwrap();
    assert!(vault.contains(&name));
    assert!(!format!("{vault:?}").contains(&secret));
    assert!(!format!("{:?}", SecretValue::new(secret.clone())).contains(&secret));
    std::fs::write(chat.join("fake-claude.log-env"), "E2E_TOKEN\nE2E_UNSET\n").unwrap();

    let codex_home = home.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    let mut launch = command(&bin, &chat, &codex_home);
    launch.env_remove("E2E_TOKEN").env_remove("E2E_UNSET");
    vault.inject(&[("E2E_TOKEN", &name)], &mut launch).unwrap();
    let warden = Warden::new(&chat);
    let mut codex = Codex::start(launch, &chat).await;
    let (echo, _) = codex.turn("hello", &warden).await;
    let (approved, decided) = codex.turn("approve", &warden).await;
    assert!(decided[0].result.is_ok(), "{decided:?}");
    let (told, recorded) = codex.close().await;

    // The process got it: its first log line is the environment.
    let env = &logged(&chat)[0]["env"];
    assert!(
        env["E2E_TOKEN"].as_str() == Some(secret.as_str()),
        "the secret did not arrive"
    );
    assert_eq!(env["E2E_UNSET"], Value::Null);

    // And nothing else did. No assertion message quotes the secret.
    let leaks = |text: &str| text.contains(&secret);
    let events: Vec<String> = (echo.iter().chain(&approved))
        .map(|body| serde_json::to_string(body).unwrap())
        .collect();
    assert!(!events.is_empty());
    assert!(
        !events.iter().any(|e| leaks(e)),
        "a parsed event holds the secret"
    );
    assert!(
        !recorded.iter().any(|r| leaks(r)),
        "a recorded line holds the secret"
    );
    assert!(
        !told.iter().any(|line| leaks(&line.to_string())),
        "the fake's stdout holds the secret"
    );
    assert!(
        !decided.iter().any(|d| leaks(&format!("{d:?}"))),
        "a decision holds the secret"
    );
}

// ---- the ACP fixture through AcpParser and map::pick_option ----

fn acp_fixture() -> Result<String, String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../server/backends/acp/tests/fixtures/acp-v1/turn.jsonl");
    std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Replays the ACP fixture; each permission request is decided by
/// `warden` and answered with the option `pick_option` chooses. The events,
/// the replies sent, and the decisions.
fn acp_replay(
    text: &str,
    cwd: &Path,
    warden: &Warden,
) -> (Vec<EventBody>, Vec<Value>, Vec<Decided>) {
    let mut parser = Lines::new(AcpParser::new(None));
    parser.handler_mut().prompt_sent(RpcId::Num(2));
    let (mut bodies, mut replies, mut decided) = (Vec::new(), Vec::new(), Vec::new());
    for line in text.lines() {
        let events = parser.feed(format!("{line}\n").as_bytes());
        for event in events {
            if let EventBody::ApprovalNeeded {
                request_id,
                tool,
                input,
                ..
            } = &event.body
            {
                let result = warden.decide(cwd, tool, input);
                let (id, options) = parser.handler_mut().answered(request_id).unwrap();
                let option = map::pick_option(&options, result.is_ok()).unwrap();
                let outcome = json!({"outcome": {"outcome": "selected", "optionId": option}});
                replies.push(serde_json::from_str(&rpc::response(&id, outcome, true)).unwrap());
                decided.push(Decided {
                    tool: tool.clone(),
                    result,
                });
            }
            bodies.push(event.body);
        }
        // Answers the parser makes itself: none in this fixture.
        assert!(parser.take_replies().is_empty());
    }
    bodies.extend(parser.finish().into_iter().map(|e| e.body));
    (bodies, replies, decided)
}

#[test]
fn the_acp_fixture_is_allowed_and_denied_by_the_same_decide() {
    let text = require!(SCENARIO, acp_fixture().map_err(h7_e2e::Skip));
    if !text.contains("session/request_permission") {
        h7_e2e::skip(SCENARIO, "the ACP fixture has no permission request");
        return;
    }
    let home = Home::new().unwrap();
    let (chat, _) = folders(&home);

    let warden = Warden::new(&chat);
    let (bodies, replies, decided) = acp_replay(&text, &chat, &warden);
    assert_eq!(decided.len(), 1, "{decided:?}");
    assert!(decided[0].result.is_ok(), "{decided:?}");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["id"], 5);
    assert_eq!(replies[0]["jsonrpc"], "2.0");
    assert_eq!(replies[0]["result"]["outcome"]["outcome"], "selected");
    assert_eq!(replies[0]["result"]["outcome"]["optionId"], "a");
    // Answered, so the turn's end withdraws nothing.
    assert!(
        !bodies
            .iter()
            .any(|b| matches!(b, EventBody::ApprovalCancelled { .. })),
        "{bodies:?}"
    );
    assert!(ended_completed(&bodies), "{bodies:?}");

    // The same decide, its budget spent: the reject option.
    let spent = Warden::new(&chat);
    for _ in 0..CAP {
        spent.decide(&chat, "Bash", &json!({})).unwrap();
    }
    let (bodies, replies, decided) = acp_replay(&text, &chat, &spent);
    let denied = decided[0].result.as_ref().unwrap_err();
    assert_eq!(denied.refusal.code(), "h7/budget_tokens");
    assert_eq!(replies[0]["result"]["outcome"]["optionId"], "r");
    assert!(ended_completed(&bodies), "{bodies:?}");
}
