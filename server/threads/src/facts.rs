//! Facts the thread system needs from backend records (Plan 6B), read
//! through one seam so the record encoding can change (Decision 4).
//! `JsonFacts` reads the JSON shape of Plan 6B's `JsonCodec`
//! (`RecordBody` tagged `record`, `EventBody` tagged `type`); Plan 7 brings
//! the reader for its schema codec.

use h7_backend_contract::{SubagentStatus, TurnStatus};
use h7_kernel::Address;
use serde_json::Value;

use crate::kinds::backend;

#[derive(Clone, Debug, PartialEq)]
pub enum Fact {
    SessionStarted {
        session_id: String,
        model: String,
    },
    TurnStarted,
    TurnEnded {
        status: TurnStatus,
        tokens: u64,
        cost_usd: Option<f64>,
    },
    Usage {
        output_tokens: u64,
    },
    Waiting,
    Resumed,
    ModelChanged {
        model: String,
    },
    AgentStarted {
        child: Address,
        parent: Address,
        description: String,
        workflow: bool,
        opaque: bool,
    },
    AgentReopened {
        child: Address,
    },
    AgentEnded {
        child: Address,
        status: SubagentStatus,
    },
    AgentProgress {
        summary: String,
    },
    AgentUsage {
        total_tokens: u64,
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
            }),
            backend::AGENT_STARTED => Some(Fact::AgentStarted {
                child: addr("child")?,
                parent: addr("parent")?,
                description: text("description").unwrap_or_default(),
                workflow: text("kind").as_deref() == Some("workflow"),
                opaque: v.get("opaque").and_then(Value::as_bool).unwrap_or(false),
            }),
            backend::AGENT_REOPENED => Some(Fact::AgentReopened {
                child: addr("child")?,
            }),
            backend::AGENT_ENDED => Some(Fact::AgentEnded {
                child: addr("child")?,
                status: serde_json::from_value(v.get("status")?.clone()).ok()?,
            }),
            backend::AGENT_PROGRESS => Some(Fact::AgentProgress {
                summary: text("summary").unwrap_or_default(),
            }),
            backend::AGENT_USAGE => Some(Fact::AgentUsage {
                total_tokens: num("total_tokens")?,
            }),
            _ => None,
        }
    }
}
