//! Hand-written node types for tests. The real ones come from the schema
//! (Task 15); these mirror their shape.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::{AddrPattern, Address};
use h7_statetree::ValueKind;
use h7_statetree::schema::{Lifetime, NodeType, NodeTypes, PropDef, Visibility};

pub static THREAD_PROPS: [PropDef; 4] = [
    PropDef {
        name: "status",
        n: 1,
        kind: ValueKind::Str,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
    PropDef {
        name: "tokens",
        n: 2,
        kind: ValueKind::U64,
        visibility: Visibility::Replicated,
        coalesce: true,
    },
    PropDef {
        name: "session_id",
        n: 3,
        kind: ValueKind::Str,
        visibility: Visibility::ServerOnly,
        coalesce: false,
    },
    PropDef {
        name: "title",
        n: 4,
        kind: ValueKind::Str,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
];
pub static THREAD: NodeType = NodeType {
    name: "Thread",
    kind: "thread",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &THREAD_PROPS,
};

pub static AGENT_PROPS: [PropDef; 4] = [
    PropDef {
        name: "status",
        n: 1,
        kind: ValueKind::Str,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
    PropDef {
        name: "tokens",
        n: 2,
        kind: ValueKind::U64,
        visibility: Visibility::Replicated,
        coalesce: true,
    },
    PropDef {
        name: "delta",
        n: 3,
        kind: ValueKind::I64,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
    PropDef {
        name: "load",
        n: 4,
        kind: ValueKind::F64,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
];
pub static AGENT: NodeType = NodeType {
    name: "Agent",
    kind: "agent",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &AGENT_PROPS,
};

pub static PRESENCE_PROPS: [PropDef; 2] = [
    PropDef {
        name: "focus",
        n: 1,
        kind: ValueKind::Addr,
        visibility: Visibility::Replicated,
        coalesce: false,
    },
    PropDef {
        name: "typing",
        n: 2,
        kind: ValueKind::Bool,
        visibility: Visibility::Replicated,
        coalesce: true,
    },
];
pub static PRESENCE: NodeType = NodeType {
    name: "Presence",
    kind: "client",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Ephemeral,
    props: &PRESENCE_PROPS,
};

pub static VAULT_PROPS: [PropDef; 1] = [PropDef {
    name: "key",
    n: 1,
    kind: ValueKind::Str,
    visibility: Visibility::ServerOnly,
    coalesce: false,
}];
pub static VAULT: NodeType = NodeType {
    name: "Vault",
    kind: "vault",
    visibility: Visibility::ServerOnly,
    lifetime: Lifetime::Derived,
    props: &VAULT_PROPS,
};

pub fn types() -> NodeTypes {
    NodeTypes::new(&[&THREAD, &AGENT, &PRESENCE, &VAULT]).unwrap()
}

pub fn a(s: &str) -> Address {
    s.parse().unwrap()
}

pub fn pat(s: &str) -> AddrPattern {
    s.parse().unwrap()
}
