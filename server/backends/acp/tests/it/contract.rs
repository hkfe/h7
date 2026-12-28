//! The backend contract suite over the ACP parser.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_acp::AcpParser;
use h7_backend_contract::{Lines, backend_contract_suite};

const TURN: &[u8] = include_bytes!("../fixtures/acp-v1/turn.jsonl");
/// The agent messages of the 0.5 tests as one stream (see the fixture
/// README): many turns, stop reasons, permissions, other sessions, and
/// output that ends mid-turn.
const FROM_05: &[u8] = include_bytes!("../fixtures/acp-v1/from-05.jsonl");
const MODE: &[u8] = br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"current_mode_update","currentModeId":"yolo"}}}
"#;

/// The agent confirms a mode before any prompt, then a turn: output that
/// ends after the mode change ends no turn (there is none).
fn mode_then_turn() -> Vec<u8> {
    let first = TURN.iter().position(|b| *b == b'\n').unwrap() + 1;
    let (session, rest) = TURN.split_at(first);
    [session, MODE, rest].concat()
}

/// A mode change after a turn ended opens none either.
fn turn_then_mode() -> Vec<u8> {
    [TURN, MODE].concat()
}

backend_contract_suite!(
    acp_contract,
    make = |options: &ParserOptions| -> Box<dyn StreamParser> {
        Box::new(Lines::new(AcpParser::new(options.session_id.clone())))
    },
    fixtures = [
        ("turn", TURN),
        ("from 0.5", FROM_05),
        ("a mode change, then a turn", mode_then_turn()),
        ("a turn, then a mode change", turn_then_mode()),
    ],
    eof = Eof::FailsOpenTurn,
    oversize = |options: &ParserOptions, max: usize| -> Box<dyn StreamParser> {
        Box::new(Lines::with_max(
            AcpParser::new(options.session_id.clone()),
            max,
        ))
    },
);
