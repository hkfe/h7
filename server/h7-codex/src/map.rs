//! One thread's app-server notifications and requests, in wire order.

use std::collections::{HashMap, HashSet};

use h7_backend::rpc::Id;
use h7_backend::{Event, Question, QuestionOption};
use serde_json::{Value, json};

/// What the reply must contain. Keep the original request's data even
/// when H7 supplies edited input with an approval.
#[derive(Debug)]
pub(crate) enum Prompt {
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
            "item/started" => return self.started(&params["item"]).into_iter().collect(),
            "item/completed" => return self.completed(&params["item"]).into_iter().collect(),
            "thread/tokenUsage/updated" => {
                self.usage = Some(params["tokenUsage"].clone());
                return Vec::new();
            }
            "turn/completed" => {
                self.thinking.clear();
                self.changes.clear();
                self.turn_ended(params["turn"]["status"] == "failed")
            }
            "thread/compacted" => compacted(),
            "error" => Event::Notice {
                text: string(&params["error"]["message"]),
            },
            "serverRequest/resolved" => {
                let Ok(id) = serde_json::from_value::<Id>(params["requestId"].clone()) else {
                    return Vec::new();
                };
                let Some(request_id) = self
                    .pending
                    .iter()
                    .find_map(|(key, (open, _))| (open == &id).then(|| key.clone()))
                else {
                    return Vec::new();
                };
                self.answered(&request_id);
                Event::ApprovalCancelled { request_id }
            }
            "thread/started"
            | "turn/started"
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

    pub(crate) fn turn_ended(&self, is_error: bool) -> Event {
        let usage = self.usage.clone().unwrap_or_else(|| json!({}));
        Event::TurnEnded {
            context_tokens: usage["last"]["totalTokens"]
                .as_u64()
                .unwrap_or(self.initial_context),
            context_window: usage["modelContextWindow"].as_u64().unwrap_or(0),
            cost_usd: 0.0,
            duration_ms: 0,
            is_error,
            usage,
        }
    }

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
            _ => return None,
        };
        Some(Event::ToolCall { id, name, input })
    }

    fn completed(&mut self, item: &Value) -> Option<Event> {
        let id = string(&item["id"]);
        let failed = item["status"] == "failed";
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
                (
                    string(&item["status"]),
                    failed || item["status"] == "declined",
                )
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
            _ => return None,
        };
        Some(Event::ToolResult {
            id,
            output,
            is_error,
        })
    }

    /// Map a server request and remember how to answer it. A notice means
    /// the method isn't supported and the driver owes Codex an RPC error.
    pub fn request(&mut self, id: &Id, method: &str, params: &Value) -> Event {
        // JSON-RPC distinguishes 7 from "7". Only disambiguate their H7
        // ids if both requests happen to be open at the same time.
        let mut request_id = request_key(id);
        while self.pending.contains_key(&request_id) {
            request_id.push('#');
        }
        let tool_use_id = params["itemId"].as_str().map(String::from);
        let (tool, input, prompt) = match method {
            "item/commandExecution/requestApproval" => (
                "Bash",
                json!({"command": params["command"], "cwd": params["cwd"], "reason": params["reason"]}),
                Prompt::Decision,
            ),
            "item/fileChange/requestApproval" => (
                "Patch",
                tool_use_id
                    .as_ref()
                    .and_then(|item| self.changes.get(item))
                    .cloned()
                    .unwrap_or_else(|| json!({"changes": []})),
                Prompt::Decision,
            ),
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
                return Event::Notice {
                    text: format!("codex: unsupported request {method}"),
                };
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

    pub(crate) fn pending(&self, request_id: &str) -> Option<&(Id, Prompt)> {
        self.pending.get(request_id)
    }

    /// Once the reply is queued, `serverRequest/resolved` is an
    /// acknowledgement and should no longer cancel the prompt.
    pub fn answered(&mut self, request_id: &str) {
        self.pending.remove(request_id);
    }
}

fn request_key(id: &Id) -> String {
    match id {
        Id::Num(n) => format!("codex-{n}"),
        Id::Str(s) => format!("codex-{s}"),
    }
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

#[cfg(test)]
mod tests;
