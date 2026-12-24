//! Minimal Codex app-server stand-in for session integration tests.
//! Selected only by the `app-server` argument. Never contacts a service.
//! Like the fake Claude, it works in the chat's folder.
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
//! - `die` exits once `turn/started` is sent.
//!
//! H7 can put a handoff before a message, from `<h7-handoff>` to
//! `</h7-handoff>` and an empty line. The message is what follows it: that
//! is what is looked at and echoed.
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
//!
//! It exits with code 1, and says on stderr what made it.
//!
//! **Logs.** `fake-codex.log` gets every stdin line as it came, before it is
//! acted on: `initialize` starts each process, `thread/start` or
//! `thread/resume` (`params.threadId`: the chat it resumed) follows, and
//! `turn/start` has the whole text the agent was sent, handoff included, in
//! `params.input[0].text`, and its chat in `params.threadId`.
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
}

impl Control {
    fn load() -> io::Result<Self> {
        let text = match std::fs::read_to_string(CONTROL) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            result => result?,
        };
        serde_json::from_str(&text).map_err(|e| io::Error::other(format!("{CONTROL}: {e}")))
    }

    /// Whether this turn is one of `fail_turns`. If so, one fewer is left.
    fn takes_failing_turn() -> io::Result<bool> {
        let mut control = Self::load()?;
        if control.fail_turns == 0 {
            return Ok(false);
        }
        control.fail_turns -= 1;
        folder::replace(CONTROL, &serde_json::to_string(&control)?)?;
        Ok(true)
    }
}

/// The user's own message in `text`: what follows H7's handoff, if it has
/// one. The end tag never stands inside a handoff.
fn without_handoff(text: &str) -> &str {
    text.strip_prefix("<h7-handoff>")
        .and_then(|rest| rest.split_once("</h7-handoff>\n\n"))
        .map_or(text, |(_, message)| message)
}

fn emit(message: Value) -> io::Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{message}")?;
    output.flush()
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

    fn failed(&self) -> io::Result<()> {
        let error = json!({"message":"The fake turn failed", "codexErrorInfo":"other",
                           "additionalDetails":null});
        self.tell("error", json!({"error":error, "willRetry":false}))?;
        emit(json!({"method":"turn/completed", "params":{
            "threadId":self.thread,
            "turn":{"id":self.id, "status":"failed", "items":[], "error":error}
        }}))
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
    // The CODEX_HOME it was started with, so a test can check that the
    // real ~/.codex is never the one a Codex backend gets.
    let home = std::env::var_os("CODEX_HOME").unwrap_or_default();
    std::fs::write("fake-codex.home", home.to_string_lossy().as_bytes())?;
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-codex.log")?;
    let mut turns = 0;
    // The turn that waits for an approval.
    let mut pending: Option<Turn> = None;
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
                let text = params["input"][0]["text"].as_str().unwrap_or_default();
                let text = without_handoff(text);
                if text == "die" {
                    return Err(io::Error::other("told to die"));
                } else if Control::takes_failing_turn()? || text == "fail" {
                    turn.failed()?;
                } else if text == "approve" {
                    turn.tell(
                        "item/agentMessage/delta",
                        json!({"itemId":"message", "delta":"Waiting for approval"}),
                    )?;
                    turn.ask(
                        "item/commandExecution/requestApproval",
                        json!({"itemId":"command", "command":"echo test", "cwd":"."}),
                    )?;
                    pending = Some(turn);
                } else if let Some(paths) = text.strip_prefix("patch:") {
                    // A file change of those paths that asks to be approved.
                    let paths: Vec<String> = serde_json::from_str(paths)?;
                    let changes: Vec<Value> = (paths.iter())
                        .map(|path| json!({"path":path, "kind":{"type":"add"}, "diff":"new\n"}))
                        .collect();
                    turn.tell(
                        "item/started",
                        json!({"item":{"id":"patch", "type":"fileChange",
                                       "status":"inProgress", "changes":changes}}),
                    )?;
                    turn.ask("item/fileChange/requestApproval", json!({"itemId":"patch"}))?;
                    pending = Some(turn);
                } else {
                    turn.completed(&format!("Codex echo: {text}"))?;
                }
            }
            None if id == 900 => {
                if let Some(turn) = pending.take() {
                    turn.completed("Approval answered")?;
                }
            }
            Some("turn/interrupt") => {
                emit(json!({"id":id, "result":{}}))?;
                if let Some(turn) = pending.take() {
                    turn.completed("Interrupted")?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
