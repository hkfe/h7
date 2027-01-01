//! Facts the thread system needs from backend records (Plan 6B), read
//! through one seam so the record encoding can change (Decision 4).
//! `JsonFacts` reads the JSON shape of Plan 6B's `JsonCodec`
//! (`RecordBody` tagged `record`, `EventBody` tagged `type`). `SchemaFacts`
//! reads what the server stores: the schema codec's `thread.<record>` kinds
//! with `pb::thread` payloads (and the JSON kinds too, so either log reads).

use h7_backend_contract::{SubagentKind, SubagentStatus, TurnStatus};
use h7_kernel::Address;
use h7_services_api::pb::thread as t;
use prost::Message;
use serde_json::Value;

use crate::kinds::backend;
use crate::kinds::backend::stored;

#[derive(Clone, Debug, PartialEq)]
pub enum Fact {
    SessionStarted {
        session_id: String,
        model: String,
        /// The backend whose native session started; `None` in older
        /// entries, which mean the applied route's.
        backend: Option<String>,
        /// Its account; `None` is the backend's default login.
        account: Option<String>,
    },
    TurnStarted,
    TurnEnded {
        status: TurnStatus,
        tokens: u64,
        /// What this turn cost, when the backend says.
        cost_usd: Option<f64>,
        /// How full the context is after the turn, of how much (0: not known).
        context_tokens: u64,
        context_window: u64,
    },
    Usage {
        output_tokens: u64,
    },
    Waiting,
    Resumed,
    ModelChanged {
        model: String,
        /// Someone chose it; else the backend reports what it runs. `None`:
        /// the log is from before this was noted.
        asked: Option<bool>,
    },
    ModeChanged {
        mode: String,
    },
    AgentStarted {
        child: Address,
        parent: Address,
        description: String,
        kind: SubagentKind,
        opaque: bool,
    },
    AgentReopened {
        child: Address,
    },
    AgentEnded {
        child: Address,
        status: SubagentStatus,
        /// Its final answer; empty when it gave none.
        result: String,
    },
    AgentProgress {
        summary: String,
    },
    AgentUsage {
        total_tokens: u64,
    },
    /// A tool call: what it does in a few words (`Read src/lib.rs`, else
    /// the tool's name).
    ToolCalled {
        words: String,
    },
}

pub trait RecordFacts: Send + Sync + 'static {
    /// The fact a record of `kind` carries, or `None` when it carries none
    /// this system uses (or cannot be read).
    fn facts(&self, kind: &str, payload: &[u8]) -> Option<Fact>;
}

pub struct JsonFacts;

impl RecordFacts for JsonFacts {
    fn facts(&self, kind: &str, payload: &[u8]) -> Option<Fact> {
        let v: Value = serde_json::from_slice(payload).ok()?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let num = |k: &str| v.get(k).and_then(Value::as_u64);
        let addr = |k: &str| text(k).and_then(|t| t.parse::<Address>().ok());
        match kind {
            backend::SESSION_STARTED => Some(Fact::SessionStarted {
                session_id: text("session_id")?,
                model: text("model").unwrap_or_default(),
                backend: text("backend").filter(|b| !b.is_empty()),
                account: text("account").filter(|a| !a.is_empty()),
            }),
            backend::TURN_STARTED => Some(Fact::TurnStarted),
            backend::TURN_ENDED => {
                let status: TurnStatus = serde_json::from_value(v.get("status")?.clone()).ok()?;
                let usage = v.get("usage");
                let part = |k: &str| {
                    usage
                        .and_then(|u| u.get(k))
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                };
                Some(Fact::TurnEnded {
                    status,
                    tokens: part("input_tokens").saturating_add(part("output_tokens")),
                    cost_usd: v.get("cost_usd").and_then(Value::as_f64),
                    context_tokens: num("context_tokens").unwrap_or(0),
                    context_window: num("context_window").unwrap_or(0),
                })
            }
            backend::USAGE => Some(Fact::Usage {
                output_tokens: num("output_tokens")?,
            }),
            backend::APPROVAL_NEEDED | backend::QUESTION => Some(Fact::Waiting),
            backend::APPROVAL | backend::ANSWER | backend::APPROVAL_CANCELLED => {
                Some(Fact::Resumed)
            }
            backend::MODEL_CHANGED => Some(Fact::ModelChanged {
                model: text("model")?,
                asked: Some(false),
            }),
            backend::MODE_CHANGED => Some(Fact::ModeChanged {
                mode: text("mode")?,
            }),
            backend::AGENT_STARTED => Some(Fact::AgentStarted {
                child: addr("child")?,
                parent: addr("parent")?,
                description: text("description").unwrap_or_default(),
                // A kind it does not know is still an agent.
                kind: v
                    .get("kind")
                    .and_then(|k| serde_json::from_value(k.clone()).ok())
                    .unwrap_or(SubagentKind::Unknown),
                opaque: v.get("opaque").and_then(Value::as_bool).unwrap_or(false),
            }),
            backend::AGENT_REOPENED => Some(Fact::AgentReopened {
                child: addr("child")?,
            }),
            backend::AGENT_ENDED => Some(Fact::AgentEnded {
                child: addr("child")?,
                status: serde_json::from_value(v.get("status")?.clone()).ok()?,
                result: text("result").unwrap_or_default(),
            }),
            backend::AGENT_PROGRESS => Some(Fact::AgentProgress {
                summary: text("summary").unwrap_or_default(),
            }),
            backend::AGENT_USAGE => Some(Fact::AgentUsage {
                total_tokens: num("total_tokens")?,
            }),
            backend::TOOL_CALL => Some(Fact::ToolCalled {
                words: text("name").unwrap_or_default(),
            }),
            _ => None,
        }
    }
}

/// Reads the records the server stores: kind `thread.<record>` with the
/// schema's `pb::thread::<Record>Event` payload (`h7_backend_services::
/// SchemaCodec`). Any other kind is read as [`JsonFacts`] reads it, so a
/// log written with the test codec still folds.
pub struct SchemaFacts;

fn turn_status(n: i32) -> Option<TurnStatus> {
    [
        (t::TurnStatus::Completed, TurnStatus::Completed),
        (t::TurnStatus::Failed, TurnStatus::Failed),
        (t::TurnStatus::Interrupted, TurnStatus::Interrupted),
    ]
    .into_iter()
    .find(|(pb, _)| *pb as i32 == n)
    .map(|(_, s)| s)
}

fn agent_status(n: i32) -> Option<SubagentStatus> {
    [
        (t::AgentStatus::Completed, SubagentStatus::Completed),
        (t::AgentStatus::Failed, SubagentStatus::Failed),
        (t::AgentStatus::Stopped, SubagentStatus::Stopped),
        (t::AgentStatus::Interrupted, SubagentStatus::Interrupted),
    ]
    .into_iter()
    .find(|(pb, _)| *pb as i32 == n)
    .map(|(_, s)| s)
}

fn agent_kind(n: i32) -> SubagentKind {
    [
        (t::AgentKind::Task, SubagentKind::Task),
        (t::AgentKind::Workflow, SubagentKind::Workflow),
        (t::AgentKind::Skill, SubagentKind::Skill),
        (t::AgentKind::Peer, SubagentKind::Peer),
    ]
    .into_iter()
    .find(|(pb, _)| *pb as i32 == n)
    .map_or(SubagentKind::Unknown, |(_, k)| k)
}

fn decode<M: Message + Default>(payload: &[u8]) -> Option<M> {
    M::decode(payload).ok()
}

impl RecordFacts for SchemaFacts {
    fn facts(&self, kind: &str, payload: &[u8]) -> Option<Fact> {
        match kind {
            stored::SESSION_STARTED => {
                let e: t::SessionStartedEvent = decode(payload)?;
                Some(Fact::SessionStarted {
                    session_id: e.session_id,
                    model: e.model,
                    backend: e.backend.filter(|b| !b.is_empty()),
                    account: e.account.filter(|a| !a.is_empty()),
                })
            }
            stored::TURN_STARTED => {
                decode::<t::TurnStartedEvent>(payload)?;
                Some(Fact::TurnStarted)
            }
            stored::TURN_ENDED => {
                let e: t::TurnEndedEvent = decode(payload)?;
                let (input, output) = e
                    .usage
                    .as_ref()
                    .map_or((0, 0), |u| (u.input_tokens, u.output_tokens));
                Some(Fact::TurnEnded {
                    status: turn_status(e.status)?,
                    tokens: input.saturating_add(output),
                    cost_usd: e.cost_usd,
                    context_tokens: e.context_tokens,
                    context_window: e.context_window,
                })
            }
            stored::USAGE => {
                let e: t::UsageEvent = decode(payload)?;
                Some(Fact::Usage {
                    output_tokens: e.output_tokens,
                })
            }
            stored::APPROVAL_NEEDED => {
                decode::<t::ApprovalNeededEvent>(payload)?;
                Some(Fact::Waiting)
            }
            stored::QUESTION => {
                decode::<t::QuestionEvent>(payload)?;
                Some(Fact::Waiting)
            }
            stored::APPROVAL => {
                decode::<t::ApprovalEvent>(payload)?;
                Some(Fact::Resumed)
            }
            stored::ANSWER => {
                decode::<t::AnswerEvent>(payload)?;
                Some(Fact::Resumed)
            }
            stored::APPROVAL_CANCELLED => {
                decode::<t::ApprovalCancelledEvent>(payload)?;
                Some(Fact::Resumed)
            }
            stored::MODEL_CHANGED => {
                let e: t::ModelChangedEvent = decode(payload)?;
                Some(Fact::ModelChanged {
                    model: e.model,
                    asked: e.asked,
                })
            }
            stored::MODE_CHANGED => {
                let e: t::ModeChangedEvent = decode(payload)?;
                Some(Fact::ModeChanged { mode: e.mode })
            }
            stored::AGENT_STARTED => {
                let e: t::AgentStartedEvent = decode(payload)?;
                Some(Fact::AgentStarted {
                    child: e.child.parse().ok()?,
                    parent: e.parent.parse().ok()?,
                    description: e.description,
                    kind: agent_kind(e.kind),
                    opaque: e.opaque,
                })
            }
            stored::AGENT_REOPENED => {
                let e: t::AgentReopenedEvent = decode(payload)?;
                Some(Fact::AgentReopened {
                    child: e.child.parse().ok()?,
                })
            }
            stored::AGENT_ENDED => {
                let e: t::AgentEndedEvent = decode(payload)?;
                Some(Fact::AgentEnded {
                    child: e.child.parse().ok()?,
                    status: agent_status(e.status)?,
                    result: e.result,
                })
            }
            stored::AGENT_PROGRESS => {
                let e: t::AgentProgressEvent = decode(payload)?;
                Some(Fact::AgentProgress { summary: e.summary })
            }
            stored::TOOL_CALL => {
                let e: t::ToolCallEvent = decode(payload)?;
                let words = e
                    .view
                    .map(|v| format!("{} {}", v.verb, v.target).trim().to_owned())
                    .filter(|w| !w.is_empty())
                    .unwrap_or(e.name);
                Some(Fact::ToolCalled { words })
            }
            stored::AGENT_USAGE => {
                let e: t::AgentUsageEvent = decode(payload)?;
                Some(Fact::AgentUsage {
                    total_tokens: e.total_tokens,
                })
            }
            stored::USER_MESSAGE => None,
            other => JsonFacts.facts(other, payload),
        }
    }
}
