//! Node types for every schema service (generated statics) and the
//! deriver for the log kinds the tree owns: prompts, notices, plugin views.

use std::collections::BTreeMap;

use bytes::Bytes;
use h7_kernel::{Address, LogEntry};
use h7_services_api::pb;
use h7_statetree::derive::{DeriveError, Deriver, Tx, child};
use h7_statetree::schema::NodeTypes;
use h7_statetree::{TreeError, Value};
use prost::Message;

/// One `pub static <KEY>_<NODE>: NodeType` (and its `<KEY>_<NODE>_PROPS`)
/// per node of every service in server/services/schema, and `ALL`.
#[allow(unused_imports)]
pub mod types {
    use h7_statetree::ValueKind;
    use h7_statetree::schema::{Lifetime, NodeType, PropDef, Visibility};
    include!(concat!(env!("OUT_DIR"), "/node_types.rs"));
}

/// Every node type of every service. A node's schema `path` is the address
/// suffix it ends with, so the type is picked by the address's last kind.
pub fn node_types() -> Result<NodeTypes, TreeError> {
    NodeTypes::new(&types::ALL)
}

/// Bump when `TreeKinds`' output for the same entries changes.
pub const RULES: u32 = 1;
/// A prompt with no `timeout_ms` closes this long after it opened.
pub const DEFAULT_PROMPT_TIMEOUT_MS: u64 = 600_000;
/// The log kinds `TreeKinds` derives (`"<key>.<event>"`, Plan 5).
pub const KINDS: [&str; 6] = [
    "tree.prompt_open",
    "tree.prompt_closed",
    "tree.notice",
    "tree.notice_cleared",
    "tree.view_set",
    "tree.view_removed",
];

/// A tree value in the client protocol's `tree.Value`.
pub fn value_to_pb(v: &Value) -> pb::tree::Value {
    let mut out = pb::tree::Value::default();
    match v {
        Value::Null => {}
        Value::Bool(b) => out.flag = Some(*b),
        Value::I64(n) => out.int = Some(*n),
        Value::U64(n) => out.uint = Some(*n),
        Value::F64(f) => out.real = Some(*f),
        Value::Str(s) => out.text = Some(s.clone()),
        Value::Bytes(b) => out.raw = Some(b.to_vec()),
        Value::Addr(a) => out.addr = Some(a.to_string()),
        Value::Time(t) => out.time = Some(*t),
        Value::List(items) => {
            out.items = Some(pb::tree::ValueList {
                items: items.iter().map(value_to_pb).collect(),
            });
        }
        Value::Map(m) => {
            out.dict = Some(pb::tree::ValueMap {
                entries: m.iter().map(|(k, v)| (k.clone(), value_to_pb(v))).collect(),
            });
        }
    }
    out
}

/// A `tree.Value` from a client as a tree value. No field set is `Null`;
/// if more than one is set, the first in field order wins. An address that
/// does not parse becomes `Null`.
pub fn value_from_pb(v: &pb::tree::Value) -> Value {
    if let Some(b) = v.flag {
        Value::Bool(b)
    } else if let Some(n) = v.int {
        Value::I64(n)
    } else if let Some(n) = v.uint {
        Value::U64(n)
    } else if let Some(f) = v.real {
        Value::F64(f)
    } else if let Some(s) = &v.text {
        Value::Str(s.clone())
    } else if let Some(b) = &v.raw {
        Value::Bytes(Bytes::from(b.clone()))
    } else if let Some(s) = &v.addr {
        s.parse::<Address>().map_or(Value::Null, Value::Addr)
    } else if let Some(t) = v.time {
        Value::Time(t)
    } else if let Some(l) = &v.items {
        Value::List(l.items.iter().map(value_from_pb).collect())
    } else if let Some(m) = &v.dict {
        Value::Map(
            m.entries
                .iter()
                .map(|(k, v)| (k.clone(), value_from_pb(v)))
                .collect::<BTreeMap<_, _>>(),
        )
    } else {
        Value::Null
    }
}

fn decode<M: Message + Default>(e: &LogEntry) -> Result<M, DeriveError> {
    M::decode(e.payload.clone()).map_err(|err| DeriveError::Payload {
        kind: e.kind.clone(),
        why: err.to_string(),
    })
}

/// Derives prompt, notice and view nodes under the log's own address from
/// the `tree.*` log kinds. Thread, agent and workflow properties come from
/// Plan 9's derivers.
pub struct TreeKinds;

impl Deriver for TreeKinds {
    fn kinds(&self) -> &'static [&'static str] {
        &KINDS
    }

    fn rules(&self) -> u32 {
        RULES
    }

    /// Fixed, so moving the type does not discard checkpoints and marks.
    fn name(&self) -> &'static str {
        "h7_gateway::kinds::TreeKinds"
    }

    fn derive(&self, owner: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        match e.kind.as_str() {
            "tree.prompt_open" => {
                let p: pb::tree::PromptOpenEvent = decode(e)?;
                let node = child(owner, "prompt", &p.id)?;
                // From the entry's own time, so derivation stays deterministic.
                let deadline = e
                    .time_ms
                    .saturating_add(p.timeout_ms.unwrap_or(DEFAULT_PROMPT_TIMEOUT_MS));
                tx.set(&node, "question", p.question);
                tx.set(
                    &node,
                    "choices",
                    Value::List(p.choices.into_iter().map(Value::Str).collect()),
                );
                tx.set(&node, "deadline_ms", Value::Time(deadline));
                tx.set(&node, "status", "open");
            }
            "tree.prompt_closed" => {
                let p: pb::tree::PromptClosedEvent = decode(e)?;
                let node = child(owner, "prompt", &p.id)?;
                tx.set(&node, "status", p.outcome);
                if let Some(answer) = p.answer {
                    tx.set(&node, "answer", answer);
                }
                // A `by` that does not parse leaves `answered_by` unset.
                if let Some(by) = p.by.and_then(|s| s.parse::<Address>().ok()) {
                    tx.set(&node, "answered_by", by);
                }
            }
            "tree.notice" => {
                let n: pb::tree::NoticeEvent = decode(e)?;
                let node = child(owner, "notice", &n.id)?;
                tx.set(&node, "level", n.level);
                tx.set(&node, "code", n.code);
                tx.set(&node, "message", n.message);
                tx.set(&node, "next", n.next);
                tx.set(&node, "at_ms", Value::Time(e.time_ms));
            }
            "tree.notice_cleared" => {
                let n: pb::tree::NoticeClearedEvent = decode(e)?;
                tx.remove(&child(owner, "notice", &n.id)?);
            }
            "tree.view_set" => {
                let v: pb::tree::ViewSetEvent = decode(e)?;
                let node = child(owner, "view", &v.surface)?;
                tx.set(&node, "title", v.title);
                tx.set(
                    &node,
                    "body",
                    v.body.as_ref().map_or(Value::Null, value_from_pb),
                );
            }
            "tree.view_removed" => {
                let v: pb::tree::ViewRemovedEvent = decode(e)?;
                tx.remove(&child(owner, "view", &v.surface)?);
            }
            other => {
                return Err(DeriveError::Payload {
                    kind: other.to_owned(),
                    why: "not a tree kind".into(),
                });
            }
        }
        Ok(())
    }
}
