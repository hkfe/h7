//! One thread's app-server notifications and requests, in wire order.

use std::collections::{HashMap, HashSet};

use h7_backend_contract::rpc::RpcId as Id;
use h7_backend_contract::{EventBody as Event, Question, QuestionOption, TurnStatus, Usage, codes};
use serde_json::{Value, json};

pub(crate) const COMMAND_APPROVAL: &str = "item/commandExecution/requestApproval";
pub(crate) const FILE_APPROVAL: &str = "item/fileChange/requestApproval";

/// What the reply must contain. Keep the original request's data even
/// when H7 supplies edited input with an approval.
#[derive(Debug, Clone)]
pub enum Prompt {
    Decision,
    Permissions(Value),
    Questions(Vec<(String, String)>),
}

/// Translates messages for a single Codex thread, without I/O.
#[derive(Debug, Default)]
pub struct Mapper {
    thinking: HashSet<String>,
    changes: HashMap<String, Value>,
    pending: HashMap<String, (Id, Prompt)>,
    usage: Option<Value>,
    initial_context: u64,
    limits: crate::limits::Follow,
    unknown_methods: HashSet<String>,
}

impl Mapper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keep a resumed thread's context until Codex reports new usage.
    pub fn with_context(tokens: u64) -> Self {
        Self {
            initial_context: tokens,
            ..Self::default()
        }
    }

    /// A notification may start a thinking block and stream its first
    /// delta together. Most other messages yield at most one event.
    pub fn notification(&mut self, method: &str, params: &Value) -> Vec<Event> {
        let event = match method {
            "item/agentMessage/delta" => Event::TextDelta {
                text: string(&params["delta"]),
            },
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let delta = Event::ThinkingDelta {
                    text: string(&params["delta"]),
                };
                if self.thinking.insert(string(&params["itemId"])) {
                    return vec![Event::ThinkingStarted, delta];
                }
                delta
            }
            "item/commandExecution/outputDelta" => Event::ToolOutput {
                id: string(&params["itemId"]),
                text: string(&params["delta"]),
            },
            "item/fileChange/patchUpdated" => {
                self.changes.insert(
                    string(&params["itemId"]),
                    json!({"changes": params["changes"]}),
                );
                return Vec::new();
            }
            "item/started" => return self.started(&params["item"]).into_iter().collect(),
            "item/completed" => {
                if params["item"]["type"] == "agentMessage" {
                    self.limits.answered();
                }
                return self.completed(&params["item"]).into_iter().collect();
            }
            "thread/tokenUsage/updated" => {
                self.usage = Some(params["tokenUsage"].clone());
                return Vec::new();
            }
            "turn/completed" => {
                self.thinking.clear();
                self.changes.clear();
                let turn = &params["turn"];
                let limits = self.limits.turn_ended(turn);
                let ended = self.turn_ended(
                    turn_status(&turn["status"]),
                    turn["durationMs"].as_u64().unwrap_or(0),
                );
                // The limit first: it says why the turn ended.
                return limits.into_iter().chain([ended]).collect();
            }
            // Codex says when a turn begins: a failure reported before any
            // content then sits inside its turn (Task 1's turn rule).
            "turn/started" => Event::TurnStarted,
            "thread/compacted" => compacted(),
            "error" => {
                let error = &params["error"];
                let retries = params["willRetry"] == true;
                let code = match error["codexErrorInfo"] == "unauthorized" && !retries {
                    true => codes::LOGIN_REFUSED,
                    false => codes::BACKEND_ERROR,
                };
                let notice = Event::error(code, string(&error["message"]));
                let limits = self.limits.error(error, retries);
                return [notice].into_iter().chain(limits).collect();
            }
            "account/rateLimits/updated" => {
                return self.limits.updated(params).into_iter().collect();
            }
            "serverRequest/resolved" => {
                let Ok(id) = serde_json::from_value::<Id>(params["requestId"].clone()) else {
                    return Vec::new();
                };
                let request_id = request_key(&id);
                if self.pending.remove(&request_id).is_none() {
                    return Vec::new();
                }
                Event::ApprovalCancelled { request_id }
            }
            "thread/started"
            | "thread/status/changed"
            | "mcpServer/startupStatus/updated"
            | "turn/diff/updated"
            | "turn/plan/updated"
            | "skills/changed"
            | "item/reasoning/summaryPartAdded" => {
                return Vec::new();
            }
            _ if method.starts_with("account/") => return Vec::new(),
            _ => {
                // Remember unknown methods once, silently for now.
                self.unknown_methods.insert(method.into());
                return Vec::new();
            }
        };
        vec![event]
    }

    pub(crate) fn turn_ended(&self, status: TurnStatus, duration_ms: u64) -> Event {
        let usage = self.usage.clone().unwrap_or_else(|| json!({}));
        Event::TurnEnded {
            context_tokens: usage["last"]["totalTokens"]
                .as_u64()
                .unwrap_or(self.initial_context),
            context_window: usage["modelContextWindow"].as_u64().unwrap_or(0),
            // Codex reports no cost: clients show n/a.
            cost_usd: None,
            duration_ms,
            status,
            usage: usage_of(&usage),
        }
    }

    /// A started item as a tool call, named in the shared tool names
    /// (`Bash`, `WebSearch`, `mcp__<server>__<tool>`) that clients
    /// render.
    fn started(&mut self, item: &Value) -> Option<Event> {
        let id = string(&item["id"]);
        let (name, input) = match item["type"].as_str()? {
            "commandExecution" => (
                "Bash".into(),
                json!({"command": item["command"], "cwd": item["cwd"]}),
            ),
            "fileChange" => {
                let input = json!({"changes": item["changes"]});
                self.changes.insert(id.clone(), input.clone());
                ("Patch".into(), input)
            }
            "mcpToolCall" => (
                format!(
                    "mcp__{}__{}",
                    string(&item["server"]),
                    string(&item["tool"])
                ),
                item["arguments"].clone(),
            ),
            "webSearch" => ("WebSearch".into(), json!({"query": item["query"]})),
            "collabAgentToolCall" => (
                "Agent".into(),
                json!({"tool": item["tool"], "prompt": item["prompt"], "receivers": item["receiverThreadIds"]}),
            ),
            _ => return None,
        };
        Some(Event::ToolCall { id, name, input })
    }

    fn completed(&mut self, item: &Value) -> Option<Event> {
        let id = string(&item["id"]);
        let failed = item["status"] == "failed" || item["status"] == "declined";
        let (output, is_error) = match item["type"].as_str()? {
            "agentMessage" => {
                return Some(Event::Text {
                    text: string(&item["text"]),
                });
            }
            "reasoning" => {
                self.thinking.remove(&id);
                let text = array(&item["summary"])
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                return Some(Event::Thinking { text });
            }
            "contextCompaction" => return Some(compacted()),
            "commandExecution" => (
                string(&item["aggregatedOutput"]),
                failed || item["exitCode"].as_i64().is_some_and(|code| code != 0),
            ),
            "fileChange" => {
                self.changes.remove(&id);
                (string(&item["status"]), failed)
            }
            "mcpToolCall" => match item["error"]["message"].as_str() {
                Some(message) => (message.into(), true),
                None => (item["result"].to_string(), failed),
            },
            "webSearch" => (
                item.get("results")
                    .filter(|r| !r.is_null())
                    .map(Value::to_string)
                    .unwrap_or_default(),
                false,
            ),
            "collabAgentToolCall" => (
                array(&item["receiverThreadIds"])
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(","),
                failed,
            ),
            _ => return None,
        };
        Some(Event::ToolResult {
            id,
            output,
            is_error,
        })
    }

    /// Map a server request and remember how to answer it. A notice means
    /// the driver must decline the approval or reject an unknown method.
    pub fn request(&mut self, id: &Id, method: &str, params: &Value) -> Event {
        let request_id = request_key(id);
        let tool_use_id = params["itemId"].as_str().map(String::from);
        let (tool, input, prompt) = match method {
            COMMAND_APPROVAL if params["kind"] == "writeStdin" => {
                return declined(
                    "terminal input (writeStdin)",
                    "H7 can only show new commands",
                );
            }
            COMMAND_APPROVAL if !params["networkApprovalContext"].is_null() => {
                return declined("network access", "H7 cannot show a network approval");
            }
            COMMAND_APPROVAL if !params["command"].is_string() => {
                return declined("a command approval", "Codex supplied no command to review");
            }
            COMMAND_APPROVAL => (
                "Bash",
                json!({"command": params["command"], "cwd": params["cwd"], "reason": params["reason"]}),
                Prompt::Decision,
            ),
            FILE_APPROVAL if !params["grantRoot"].is_null() => {
                return declined(
                    "directory write access",
                    "H7 can only show individual file changes",
                );
            }
            FILE_APPROVAL => {
                let mut input = tool_use_id
                    .as_ref()
                    .and_then(|item| self.changes.get(item))
                    .cloned()
                    .unwrap_or_else(|| json!({"changes": []}));
                if let Some(reason) = params["reason"].as_str() {
                    input["reason"] = json!(reason);
                }
                ("Patch", input, Prompt::Decision)
            }
            "item/permissions/requestApproval" => (
                "Permissions",
                params.clone(),
                Prompt::Permissions(params["permissions"].clone()),
            ),
            "item/tool/requestUserInput" => {
                let questions = array(&params["questions"]);
                let ids = questions
                    .iter()
                    .map(|q| (string(&q["id"]), string(&q["question"])))
                    .collect();
                self.pending
                    .insert(request_id.clone(), (id.clone(), Prompt::Questions(ids)));
                return Event::Question {
                    request_id,
                    questions: questions.iter().map(question).collect(),
                    input: params.clone(),
                    tool_use_id,
                };
            }
            _ => {
                return Event::warn(
                    codes::UNSUPPORTED,
                    format!("codex: unsupported request {method}"),
                );
            }
        };
        self.pending
            .insert(request_id.clone(), (id.clone(), prompt));
        Event::ApprovalNeeded {
            request_id,
            tool: tool.into(),
            input,
            tool_use_id,
        }
    }

    /// The changes file-change item `item` showed, if this mapper saw it.
    pub(crate) fn change(&self, item: &str) -> Option<&Value> {
        self.changes.get(item)
    }

    /// A file-change approval whose changes another thread's mapper saw
    /// (a child agent's): mapped and kept here like one of this thread's.
    pub(crate) fn request_with_change(&mut self, id: &Id, params: &Value, change: Value) -> Event {
        let item = string(&params["itemId"]);
        let own = self.changes.insert(item.clone(), change);
        let event = self.request(id, FILE_APPROVAL, params);
        match own {
            Some(own) => self.changes.insert(item, own),
            None => self.changes.remove(&item),
        };
        event
    }

    pub fn pending(&self, request_id: &str) -> Option<&(Id, Prompt)> {
        self.pending.get(request_id)
    }

    /// Once the reply is queued, `serverRequest/resolved` is an
    /// acknowledgement and should no longer cancel the prompt.
    pub fn answered(&mut self, request_id: &str) {
        self.pending.remove(request_id);
    }
}

pub(crate) fn declined(what: &str, why: &str) -> Event {
    Event::warn(
        codes::DECLINED,
        format!("codex: declined {what} because {why}."),
    )
}

fn request_key(id: &Id) -> String {
    h7_backend_contract::rpc::key("codex", id)
}

fn question(q: &Value) -> Question {
    Question {
        question: string(&q["question"]),
        header: string(&q["header"]),
        multi_select: false,
        options: array(&q["options"])
            .iter()
            .map(|option| QuestionOption {
                label: string(&option["label"]),
                description: string(&option["description"]),
            })
            .collect(),
    }
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().into()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn compacted() -> Event {
    // Neither form of the notification includes token counts.
    Event::Compacted {
        pre_tokens: 0,
        post_tokens: 0,
    }
}

/// A `thread/tokenUsage/updated` `tokenUsage` as H7's usage: the last
/// request's counts; Codex has no cache writes.
pub(crate) fn usage_of(token_usage: &Value) -> Usage {
    let last = &token_usage["last"];
    let count = |key: &str| last[key].as_u64().unwrap_or(0);
    Usage {
        input_tokens: count("inputTokens"),
        output_tokens: count("outputTokens"),
        cache_read_tokens: count("cachedInputTokens"),
        cache_write_tokens: 0,
        raw: token_usage.clone(),
    }
}

/// A Codex turn status as H7's.
pub(crate) fn turn_status(status: &Value) -> TurnStatus {
    match status.as_str() {
        Some("failed") => TurnStatus::Failed,
        Some("interrupted") => TurnStatus::Interrupted,
        _ => TurnStatus::Completed,
    }
}

#[cfg(test)]
mod tests;
