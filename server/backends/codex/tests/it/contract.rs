//! The backend contract suite over the Codex parser.
//!
//! `eof = LeftToRuntime`: the Codex parser ends no turn when the output
//! ends mid-turn (the ACP parser does). Whether that is the parser's job or
//! the runtime's is open (Plan 6B); until it is decided, the suite checks
//! that the parser leaves the turn to the runtime.
//!
//! `collab.jsonl` is not a fixture here: a Codex collaboration agent runs
//! its own turns, and the suite allows turn starts and ends of the main
//! agent only. `tests/collab.rs` runs the other rules over it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_codex::CodexParser;
use h7_backend_contract::{Lines, backend_contract_suite};

backend_contract_suite!(
    codex_contract,
    make = |options: &ParserOptions| -> Box<dyn StreamParser> {
        Box::new(Lines::new(CodexParser::new(
            options.session_id.clone(),
            options.context_tokens,
        )))
    },
    fixtures = [
        (
            "turn",
            include_bytes!("../fixtures/codex-0.178.0/turn.jsonl")
        ),
        (
            "question",
            include_bytes!("../fixtures/codex-0.178.0/question.jsonl")
        ),
    ],
    eof = Eof::LeftToRuntime,
    oversize = |options: &ParserOptions, max: usize| -> Box<dyn StreamParser> {
        Box::new(Lines::with_max(
            CodexParser::new(options.session_id.clone(), options.context_tokens),
            max,
        ))
    },
);
