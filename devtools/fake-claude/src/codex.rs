//! Minimal Codex app-server stand-in for session integration tests.
//! Selected only by the `app-server` argument. Never contacts a service.
//!
//! `model/list` answers with `fake-codex.models.json` in the working folder:
//! one result (`{"data":[...]}`), or a list of them, sent as pages with a
//! `nextCursor` added to all but the last. Without the file it answers
//! "method not found", like a Codex too old to list its models.

use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

fn emit(message: Value) -> io::Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{message}")?;
    output.flush()
}

fn completed(turn: &str, text: &str) -> io::Result<()> {
    emit(json!({"method":"item/agentMessage/delta", "params":{
        "threadId":"fake-codex-thread", "turnId":turn, "itemId":"message", "delta":text
    }}))?;
    emit(json!({"method":"item/completed", "params":{
        "threadId":"fake-codex-thread", "turnId":turn,
        "item":{"id":"message", "type":"agentMessage", "text":text}
    }}))?;
    emit(json!({"method":"turn/completed", "params":{
        "threadId":"fake-codex-thread", "turn":{"id":turn, "status":"completed", "items":[]}
    }}))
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
    let mut pending = None;
    for line in io::stdin().lock().lines() {
        let line = line?;
        writeln!(log, "{line}")?;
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
            Some("thread/start" | "thread/resume") => {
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
                    "thread":{"id":"fake-codex-thread"}, "model":"fake-codex-model",
                    "cwd":params["cwd"], "approvalPolicy":params["approvalPolicy"],
                    "approvalsReviewer":"user", "sandbox":sandbox
                }}))?;
            }
            Some("turn/start") => {
                turns += 1;
                let turn = format!("turn-{turns}");
                emit(json!({"id":id, "result":{"turn":{"id":turn, "status":"inProgress"}}}))?;
                emit(json!({"method":"turn/started", "params":{
                    "threadId":"fake-codex-thread", "turn":{"id":turn, "status":"inProgress"}
                }}))?;
                let text = params["input"][0]["text"].as_str().unwrap_or_default();
                if text == "approve" {
                    emit(json!({"method":"item/agentMessage/delta", "params":{
                        "threadId":"fake-codex-thread", "turnId":turn,
                        "itemId":"message", "delta":"Waiting for approval"
                    }}))?;
                    emit(
                        json!({"id":900, "method":"item/commandExecution/requestApproval", "params":{
                            "threadId":"fake-codex-thread", "turnId":turn,
                            "itemId":"command", "command":"echo test", "cwd":"."
                        }}),
                    )?;
                    pending = Some(turn);
                } else if let Some(paths) = text.strip_prefix("patch:") {
                    // `patch:["/a/b.rs", ...]`: a file change of those
                    // paths that asks to be approved.
                    let paths: Vec<String> = serde_json::from_str(paths)?;
                    let changes: Vec<Value> = (paths.iter())
                        .map(|path| json!({"path":path, "kind":{"type":"add"}, "diff":"new\n"}))
                        .collect();
                    emit(json!({"method":"item/started", "params":{
                        "threadId":"fake-codex-thread", "turnId":turn,
                        "item":{"id":"patch", "type":"fileChange", "status":"inProgress", "changes":changes}
                    }}))?;
                    emit(
                        json!({"id":900, "method":"item/fileChange/requestApproval", "params":{
                            "threadId":"fake-codex-thread", "turnId":turn, "itemId":"patch"
                        }}),
                    )?;
                    pending = Some(turn);
                } else {
                    completed(&turn, &format!("Codex echo: {text}"))?;
                }
            }
            None if id == 900 => {
                if let Some(turn) = pending.take() {
                    completed(&turn, "Approval answered")?;
                }
            }
            Some("turn/interrupt") => {
                emit(json!({"id":id, "result":{}}))?;
                if let Some(turn) = pending.take() {
                    completed(&turn, "Interrupted")?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
