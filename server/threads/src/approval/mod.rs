//! The approval gate, ported from 0.5 (spec 16: "Approval rules, gate
//! logic: port to the thread actor"). `rules` and `gate` are copies of
//! `server/h7-core/src/{rules,gate}.rs` with typed errors and async hooks;
//! `kept` holds rules kept beyond one request; `narrow` applies the
//! approvals service's deny and ask rules; `plugins` runs plugins'
//! `tool.check` and puts both together for the gate.

pub mod gate;
pub mod kept;
pub mod logins;
pub mod narrow;
pub mod plugins;
pub mod rules;
