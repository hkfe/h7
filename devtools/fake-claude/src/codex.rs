//! Minimal Codex app-server stand-in for session integration tests.
//! Selected only by the `app-server` argument. Never contacts a service.
//! Like the fake Claude, it works in the chat's folder. Started in the
//! system's temp folder, which is where H7 asks for the plan's usage, it
//! works in `CODEX_HOME` instead, if that is set and there: its files, the
//! control file too, are there then.
//!
//! **Threads.** The first `thread/start` in a folder gives the id
//! `fake-codex-thread`, later ones `fake-codex-thread-2`, `-3` and so on,
//! whichever process answers (`fake-codex.threads` keeps the count; a
//! refused start does not count). `thread/resume` answers with the id
//! asked for, known here or not.
//!
//! **Messages.** Each is echoed as `Codex echo: <message>`, but for:
//!
//! - `approve` asks to run a command, `patch:["/a/b.rs", ...]` to change
//!   those files;
//! - `fail` ends its turn with status `failed`, after an `error`;
//! - `spawn` runs one collaboration agent, as Codex 0.178 does: a
//!   `spawnAgent` call gives the thread `<thread>-agent-<turn>`, which has
//!   a turn of its own that says `Agent echo: spawn`, then a `closeAgent`
//!   call closes it and the main turn completes;
//! - `die` exits once `turn/started` is sent.
//!
//! H7 can put a seed before a message, from `<h7-history ...>` to
//! `</h7-history>` and an empty line (or 0.5's `<h7-handoff>` frame). The
//! message is what follows it: that is what is looked at and echoed.
//!
//! **Failing on demand.** `fake-codex.control.json` is read at every start,
//! resume and turn, so a test can change it while the process runs. All
//! fields are optional. Bad JSON and unknown fields end the process with an
//! error on stderr.
//!
//! - `fail_start`, `fail_resume`: a text; `thread/start` or `thread/resume`
//!   is answered with it as an error.
//! - `exit_before_start`: `true` exits in place of answering
//!   `thread/start` or `thread/resume`.
//! - `exit_after_start`: `true` answers it, then exits before it reads a
//!   turn.
//! - `fail_turns`: how many turns fail from now on, whatever their message,
//!   as `fail` does. Each one takes 1 off the number in the file, so it
//!   holds over processes, and the file says how many are left.
//! - `limit_turns`: the same, but they fail with the `codexErrorInfo`
//!   `usageLimitExceeded`. They go before those of `fail_turns`.
//! - `tell_limits`: a `RateLimitSnapshot`, sent as
//!   `account/rateLimits/updated` before each `thread/start` or
//!   `thread/resume` is answered, and in each turn once it started.
//! - `usage`: how `account/rateLimits/read` is answered:
//!   - `"fine"` (the default): 10 % of five hours and 20 % of the week
//!     used, `ordinaryUsageAllowed`;
//!   - `"used_up"`: all of the five hours used, and not allowed;
//!   - `"signed_out"`, `"missing"`: an error, as without an account and
//!     from a version that does not know the method;
//!   - `"slow"`: never;
//!   - `{"error": "<text>"}`: that error;
//!   - `{"result": {...}}`: that result.
//!
//! The windows of its own values reset in the year 2100. No answer of a real
//! Codex was recorded for these: fields and names are from its app-server
//! schema, the texts are made up.
//!
//! It exits with code 1, and says on stderr what made it.
//!
//! **Logs.** `fake-codex.log` gets every stdin line as it came, before it is
//! acted on: `initialize` starts each process, `thread/start` or
//! `thread/resume` (`params.threadId`: the chat it resumed) follows, and
//! `turn/start` has the whole text the agent was sent, handoff included, in
//! `params.input[0].text`, and its chat in `params.threadId`.
//! With `fake-claude.log-env` in the folder (variable names, one a line),
//! as for the fake Claude, the first line of each process is
//! `{"env": {name: value or null}}`: the environment it was started in.
//!
//! **Approvals.** The answer to request 900 takes effect as in Codex: the
//! item it asked about completes before the turn does. An accepted command
//! completes with the output `test`; an accepted patch writes each `add`
//! (its `diff` as the file's text) and completes, or fails if a file cannot
//! be written. A declined or cancelled one ends as `declined` and changes
//! nothing.
//! `fake-codex.home` has the `CODEX_HOME` of the last process.
//!
//! **Models.** `model/list` answers with `fake-codex.models.json` in the
//! working folder: one result (`{"data":[...]}`), or a list of them, sent as
//! pages with a `nextCursor` added to all but the last. Without the file it
//! answers "method not found", like a Codex too old to list its models.

use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::folder;

const CONTROL: &str = "fake-codex.control.json";

/// `fake-codex.control.json`; see the module docs.
#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Control {
    #[serde(skip_serializing_if = "Option::is_none")]
    fail_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fail_resume: Option<String>,
    exit_before_start: bool,
    exit_after_start: bool,
    fail_turns: u32,
    limit_turns: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    tell_limits: Option<Value>,
    usage: Usage,
}

/// How `account/rateLimits/read` is answered.
#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Usage {
    #[default]
    Fine,
    UsedUp,
    SignedOut,
    Missing,
    Slow,
    Error(String),
    Result(Value),
}

/// How a turn is told to fail.
enum Failing {
    Other,
    UsageLimit,
}

impl Control {
    fn load() -> io::Result<Self> {
        let text = match std::fs::read_to_string(CONTROL) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            result => result?,
        };
        serde_json::from_str(&text).map_err(|e| io::Error::other(format!("{CONTROL}: {e}")))
    }

    /// How this turn fails, if it is one of `limit_turns` or `fail_turns`.
    /// If so, one fewer is left.
    fn takes_failing_turn() -> io::Result<Option<Failing>> {
        let mut control = Self::load()?;
        let (left, failing) = match (control.limit_turns, control.fail_turns) {
            (0, 0) => return Ok(None),
            (0, _) => (&mut control.fail_turns, Failing::Other),
            _ => (&mut control.limit_turns, Failing::UsageLimit),
        };
        *left -= 1;
        folder::replace(CONTROL, &serde_json::to_string(&control)?)?;
        Ok(Some(failing))
    }
}

/// Sends `tell_limits`, if there is one.
fn tell_limits(control: &Control) -> io::Result<()> {
    match &control.tell_limits {
        Some(limits) => emit(json!({
            "method":"account/rateLimits/updated", "params":{"rateLimits":limits}
        })),
        None => Ok(()),
    }
}

/// Answers `account/rateLimits/read`.
fn read_limits(id: &Value) -> io::Result<()> {
    let known = |used: u32, allowed: bool| {
        let window = |used: u32, minutes: u32| json!({"usedPercent":used, "windowDurationMins":minutes, "resetsAt":4_102_444_800_u64});
        json!({"result":{
            "rateLimits":{"limitId":"codex", "primary":window(used, 300),
                          "secondary":window(20, 10080)},
            "ordinaryUsageAllowed":allowed
        }})
    };
    let error = |code: i32, why: &str| json!({"error":{"code":code, "message":why}});
    let mut answer = match Control::load()?.usage {
        Usage::Fine => known(10, true),
        Usage::UsedUp => known(100, false),
        Usage::SignedOut => error(-32600, "authentication required to read rate limits"),
        Usage::Missing => error(-32601, "unknown method account/rateLimits/read"),
        Usage::Slow => return Ok(()),
        Usage::Error(why) => error(-32603, &why),
        Usage::Result(result) => json!({"result":result}),
    };
    answer["id"] = id.clone();
    emit(answer)
}

/// The user's own message in `text`: what follows H7's seed or handoff,
/// if it has one. The end tag never stands inside a frame.
fn without_handoff(text: &str) -> &str {
    after_frame(text, "<h7-history", "\n</h7-history>\n\n")
        .or_else(|| after_frame(text, "<h7-handoff>", "</h7-handoff>\n\n"))
        .unwrap_or(text)
}

/// What follows `close` in `text` when `text` starts with `open`.
fn after_frame<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(open)?;
    rest.split_once(close).map(|(_, message)| message)
}

fn emit(message: Value) -> io::Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{message}")?;
    output.flush()
}

/// What a turn waits to have approved.
enum Asked {
    Command,
    /// The paths of a patch and the text each gets.
    Patch(Vec<(String, String)>),
}

/// Whether the answer to an approval accepts it: `accept`,
/// `acceptForSession`, or an accept that amends the policy.
fn accepts(answer: &Value) -> bool {
    match &answer["result"]["decision"] {
        Value::String(decision) => decision.starts_with("accept"),
        Value::Object(decision) => decision.keys().any(|key| key.starts_with("accept")),
        _ => false,
    }
}

/// The item `asked` is about, completed as `answer` decided.
fn answered(turn: &Turn, asked: &Asked, answer: &Value) -> io::Result<()> {
    let accepted = accepts(answer);
    let item = match asked {
        Asked::Command if accepted => json!({"id":"command", "type":"commandExecution",
            "command":"echo test", "cwd":".", "status":"completed",
            "aggregatedOutput":"test\n", "exitCode":0}),
        Asked::Command => json!({"id":"command", "type":"commandExecution",
            "command":"echo test", "cwd":".", "status":"declined"}),
        Asked::Patch(files) => {
            let status = if !accepted {
                "declined"
            } else if files
                .iter()
                .all(|(path, text)| std::fs::write(path, text).is_ok())
            {
                "completed"
            } else {
                "failed"
            };
            let changes: Vec<Value> = (files.iter())
                .map(|(path, text)| json!({"path":path, "kind":{"type":"add"}, "diff":text}))
                .collect();
            json!({"id":"patch", "type":"fileChange", "status":status, "changes":changes})
        }
    };
    turn.tell("item/completed", json!({"item":item}))
}

/// `{"env": {...}}` of the variables `fake-claude.log-env` names, if it
/// is there.
fn env_record() -> Option<String> {
    let names = std::fs::read_to_string("fake-claude.log-env").ok()?;
    let env: serde_json::Map<String, Value> = (names.lines())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| (name.to_string(), json!(std::env::var(name).ok())))
        .collect();
    Some(json!({ "env": env }).to_string())
}

/// A turn that has started, and the thread it is in.
struct Turn {
    thread: String,
    id: String,
}

impl Turn {
    /// Sends `method` with `params` and the ids of this turn.
    fn tell(&self, method: &str, mut params: Value) -> io::Result<()> {
        params["threadId"] = json!(self.thread);
        params["turnId"] = json!(self.id);
        emit(json!({"method":method, "params":params}))
    }

    /// Asks H7 for an approval, as request 900.
    fn ask(&self, method: &str, mut params: Value) -> io::Result<()> {
        params["threadId"] = json!(self.thread);
        params["turnId"] = json!(self.id);
        emit(json!({"id":900, "method":method, "params":params}))
    }

    fn completed(&self, text: &str) -> io::Result<()> {
        self.tell(
            "item/agentMessage/delta",
            json!({"itemId":"message", "delta":text}),
        )?;
        self.tell(
            "item/completed",
            json!({"item":{"id":"message", "type":"agentMessage", "text":text}}),
        )?;
        emit(json!({"method":"turn/completed", "params":{
            "threadId":self.thread, "turn":{"id":self.id, "status":"completed", "items":[]}
        }}))
    }

    /// One collaboration agent on its own thread: spawned, its turn run
    /// and closed, as in `server/backends/codex/tests/fixtures/codex-0.178.0/collab.jsonl`.
    fn collaborate(&self, text: &str) -> io::Result<()> {
        let child = format!("{}-agent-{}", self.thread, self.id);
        let call = |id: &str, tool: &str, status: &str, receivers: Value| {
            json!({"item":{"id":id, "type":"collabAgentToolCall", "tool":tool,
                           "status":status, "senderThreadId":self.thread,
                           "receiverThreadIds":receivers, "prompt":text}})
        };
        self.tell(
            "item/started",
            call("spawn", "spawnAgent", "inProgress", json!([])),
        )?;
        self.tell(
            "item/completed",
            call("spawn", "spawnAgent", "completed", json!([child])),
        )?;
        let agent = Turn {
            thread: child.clone(),
            id: format!("{}-agent", self.id),
        };
        let about = json!({"id":agent.id, "status":"inProgress", "items":[]});
        emit(json!({"method":"turn/started", "params":{"threadId":agent.thread, "turn":about}}))?;
        agent.completed(&format!("Agent echo: {text}"))?;
        self.tell(
            "item/started",
            call("close", "closeAgent", "inProgress", json!([child])),
        )?;
        self.tell(
            "item/completed",
            call("close", "closeAgent", "completed", json!([child])),
        )
    }

    fn failed(&self, failing: Failing) -> io::Result<()> {
        let (message, info) = match failing {
            Failing::Other => ("The fake turn failed", "other"),
            Failing::UsageLimit => ("You've hit your usage limit.", "usageLimitExceeded"),
        };
        let error = json!({"message":message, "codexErrorInfo":info,
                           "additionalDetails":null});
        self.tell("error", json!({"error":error, "willRetry":false}))?;
        emit(json!({"method":"turn/completed", "params":{
            "threadId":self.thread,
            "turn":{"id":self.id, "status":"failed", "items":[], "error":error}
        }}))
    }
}

/// H7 asks for the usage from the system's temp folder, which every test
/// shares: `CODEX_HOME` is the test's own.
fn work_in_home_for_usage() {
    let real = |path: std::path::PathBuf| path.canonicalize().ok();
    let here = std::env::current_dir().ok().and_then(real);
    if here.is_some()
        && here == real(std::env::temp_dir())
        && let Some(home) = std::env::var_os("CODEX_HOME").filter(|home| !home.is_empty())
    {
        let _ = std::env::set_current_dir(home);
    }
}

/// Answers `thread/start` and `thread/resume`.
fn open_thread(request: &Value) -> io::Result<()> {
    let id = &request["id"];
    let params = &request["params"];
    let resume = request["method"] == "thread/resume";
    let control = Control::load()?;
    if control.exit_before_start {
        return Err(io::Error::other("told to exit before the thread starts"));
    }
    let refused = if resume {
        &control.fail_resume
    } else {
        &control.fail_start
    };
    if let Some(why) = refused {
        return emit(json!({"id":id, "error":{"code":-32603, "message":why}}));
    }
    let thread = if resume {
        params["threadId"].clone()
    } else {
        let n = folder::next_number("fake-codex.threads")?;
        json!(folder::numbered("fake-codex-thread", n))
    };
    tell_limits(&control)?;
    let sandbox = match params["sandbox"].as_str() {
        Some("read-only") => json!({"type":"readOnly", "networkAccess":false}),
        Some("workspace-write") => json!({
            "type":"workspaceWrite", "writableRoots":[], "networkAccess":false,
            "excludeTmpdirEnvVar":false, "excludeSlashTmp":false
        }),
        Some("danger-full-access") => json!({"type":"dangerFullAccess"}),
        _ => Value::Null,
    };
    emit(json!({"id":id, "result":{
        "thread":{"id":thread}, "model":"fake-codex-model",
        "cwd":params["cwd"], "approvalPolicy":params["approvalPolicy"],
        "approvalsReviewer":"user", "sandbox":sandbox
    }}))?;
    if control.exit_after_start {
        return Err(io::Error::other("told to exit once the thread started"));
    }
    Ok(())
}

/// The answer to `model/list`, without its id.
fn models(cursor: &Value) -> io::Result<Value> {
    let text = match std::fs::read_to_string("fake-codex.models.json") {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(json!({"error":{"code":-32601, "message":"unknown method model/list"}}));
        }
        Err(error) => return Err(error),
    };
    let pages = match serde_json::from_str(&text)? {
        Value::Array(pages) => pages,
        page => vec![page],
    };
    // The cursor is the number of the page it leads to.
    let at = match cursor.as_str() {
        Some(cursor) => cursor.parse().unwrap_or(pages.len()),
        None => 0,
    };
    let Some(mut page) = pages.get(at).cloned() else {
        return Ok(json!({"error":{"code":-32602, "message":"unknown cursor"}}));
    };
    if at + 1 < pages.len() {
        page["nextCursor"] = json!((at + 1).to_string());
    }
    Ok(json!({"result":page}))
}

pub fn run() -> io::Result<()> {
    work_in_home_for_usage();
    // The CODEX_HOME it was started with, so a test can check that the
    // real ~/.codex is never the one a Codex backend gets.
    let home = std::env::var_os("CODEX_HOME").unwrap_or_default();
    std::fs::write("fake-codex.home", home.to_string_lossy().as_bytes())?;
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-codex.log")?;
    if let Some(env) = env_record() {
        folder::log_line(&mut log, &env)?;
    }
    let mut turns = 0;
    // The turn that waits for an approval, and what it asked.
    let mut pending: Option<(Turn, Asked)> = None;
    for line in io::stdin().lock().lines() {
        let line = line?;
        folder::log_line(&mut log, &line)?;
        log.flush()?;
        let message: Value = serde_json::from_str(&line)?;
        let id = &message["id"];
        let params = &message["params"];
        match message["method"].as_str() {
            Some("initialize") => emit(json!({"id":id, "result":{}}))?,
            Some("model/list") => {
                let mut answer = models(&params["cursor"])?;
                answer["id"] = id.clone();
                emit(answer)?;
            }
            Some("thread/start" | "thread/resume") => open_thread(&message)?,
            Some("account/rateLimits/read") => read_limits(id)?,
            Some("turn/start") => {
                turns += 1;
                let turn = Turn {
                    thread: params["threadId"].as_str().unwrap_or_default().into(),
                    id: format!("turn-{turns}"),
                };
                let about = json!({"id":turn.id, "status":"inProgress"});
                emit(json!({"id":id, "result":{"turn":about}}))?;
                emit(json!({"method":"turn/started", "params":{
                    "threadId":turn.thread, "turn":about
                }}))?;
                tell_limits(&Control::load()?)?;
                let text = params["input"][0]["text"].as_str().unwrap_or_default();
                let text = without_handoff(text);
                if text == "die" {
                    return Err(io::Error::other("told to die"));
                } else if let Some(failing) = Control::takes_failing_turn()? {
                    turn.failed(failing)?;
                } else if text == "fail" {
                    turn.failed(Failing::Other)?;
                } else if text == "spawn" {
                    turn.collaborate(text)?;
                    turn.completed("Codex echo: spawn")?;
                } else if text == "approve" {
                    turn.tell(
                        "item/agentMessage/delta",
                        json!({"itemId":"message", "delta":"Waiting for approval"}),
                    )?;
                    turn.ask(
                        "item/commandExecution/requestApproval",
                        json!({"itemId":"command", "command":"echo test", "cwd":"."}),
                    )?;
                    pending = Some((turn, Asked::Command));
                } else if let Some(paths) = text.strip_prefix("patch:") {
                    // A file change of those paths that asks to be approved.
                    let paths: Vec<String> = serde_json::from_str(paths)?;
                    let files: Vec<(String, String)> = (paths.into_iter())
                        .map(|path| (path, "new\n".into()))
                        .collect();
                    let changes: Vec<Value> = (files.iter())
                        .map(
                            |(path, text)| json!({"path":path, "kind":{"type":"add"}, "diff":text}),
                        )
                        .collect();
                    turn.tell(
                        "item/started",
                        json!({"item":{"id":"patch", "type":"fileChange",
                                       "status":"inProgress", "changes":changes}}),
                    )?;
                    turn.ask("item/fileChange/requestApproval", json!({"itemId":"patch"}))?;
                    pending = Some((turn, Asked::Patch(files)));
                } else {
                    turn.completed(&format!("Codex echo: {text}"))?;
                }
            }
            None if id == 900 => {
                if let Some((turn, asked)) = pending.take() {
                    answered(&turn, &asked, &message)?;
                    turn.completed("Approval answered")?;
                }
            }
            Some("turn/interrupt") => {
                emit(json!({"id":id, "result":{}}))?;
                if let Some((turn, _)) = pending.take() {
                    turn.completed("Interrupted")?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
