//! Test support for backends and the crates that use them (feature
//! `testing`): a fake backend, and the contract suite every backend's
//! parser passes.
//!
//! # The fake backend
//!
//! [`fake_backend()`] is a [`Backend`](crate::Backend) (id `fake`) whose
//! output is scripted. Its parser is [`Lines`](crate::Lines) over a
//! [`FakeHandler`]: each line is one serialized
//! [`BackendEvent`](crate::BackendEvent), `{"reply":"<line>"}` (handed over
//! by `take_replies`) or `{"response":{..}}` (a JSON-RPC reply to one of
//! H7's requests, handed over by `take_responses`). Any other line is one
//! `BAD_LINE` warning. Output that ends mid-turn fails the turn: a
//! `TURN_FAILED` error notice, then `TurnEnded` with status `Failed`.
//!
//! [`Script`] writes that output (text, thinking, tool calls and results,
//! approvals, questions, nested subagents, usage, turn ends, junk and raw
//! lines), and [`FakeAgent`] answers each user input with the next scripted
//! turn. Crates above the backend boundary (the runtime, the services)
//! test against the fake instead of a real agent CLI, and do not test the
//! backend contract again.
//!
//! # The contract suite
//!
//! [`backend_contract_suite!`](crate::backend_contract_suite) checks the
//! rules every parser keeps, one `#[test]` per rule, over the backend's
//! fixtures and inputs made from them:
//!
//! - events, replies and responses are the same however the output is
//!   split (whole, chunks of 1, 2, 3, 7 and 64 bytes, cuts at every newline);
//! - turns are bracketed: one `TurnStarted` per turn, `TurnEnded` and turn
//!   content only inside a turn, brackets only of the main agent;
//! - a junk line is exactly one `BAD_LINE` warning and the next line still
//!   parses; so is a line over the limit;
//! - every warning and error notice carries a code from [`codes`](crate::codes);
//! - subagent events come only after their `SubagentSpawned`, and each
//!   subagent finishes at most once;
//! - a second `finish()`, and empty output, give nothing;
//! - output that ends between turns ends with nothing more said, also after
//!   an event that opens no turn;
//! - output that ends mid-turn ends as the backend declares ([`Eof`]);
//! - every reply is one line of valid JSON-RPC.
//!
//! It is deterministic: no random inputs, sleeps or time limits. Random
//! chunking and mutated input belong to the nightly suites.
//!
//! A backend crate adds the contract crate as a dev-dependency with this
//! feature, and calls the macro from a test file:
//!
//! ```toml
//! [dev-dependencies]
//! h7-backend-contract = { path = "../contract", features = ["testing"] }
//! ```
//!
//! ```ignore
//! use h7_backend_contract::{Lines, backend_contract_suite};
//!
//! backend_contract_suite!(
//!     acp_contract,
//!     make = |options: &ParserOptions| -> Box<dyn StreamParser> {
//!         Box::new(Lines::new(AcpParser::new(options.session_id.clone())))
//!     },
//!     fixtures = [("turn", include_bytes!("fixtures/acp-v1/turn.jsonl"))],
//!     eof = Eof::FailsOpenTurn,
//! );
//! ```
//!
//! `tests/fake_contract.rs` runs the suite against the fake itself.

mod fake;
mod suite;

pub use fake::{FakeAgent, FakeBackend, FakeHandler, JUNK, Script, fake_backend};
pub use suite::{Eof, KNOWN_CODES, MakeLimitedParser, MakeParser, Output, SUITE_JUNK, Suite, run};
