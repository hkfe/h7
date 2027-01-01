//! Targets for the 0.6 backend line parsers (Codex, ACP and Claude Code's
//! stream-json): every stream goes through
//! the parser's [`StreamParser`] whole and split another way, and the
//! events must not depend on the split and must keep the contract's
//! promises (turns, subagents, coded notices, one warning per bad line).
//!
//! An input is three header bytes, then the stream:
//! - byte 0: how the stream is split (see [`chunks`]);
//! - byte 1: the chunk size or the seed of the split;
//! - byte 2: the setup: bits 0-1 the line limit ([`max_line`]), bit 2 an
//!   oversized line put first, bits 3-4 the parser's options.

use std::collections::HashSet;

use h7_backend_acp::AcpParser;
use h7_backend_claude::wire::HookEvent;
use h7_backend_codex::CodexParser;
use h7_backend_contract::lenient::lenient;
use h7_backend_contract::rpc::{self, RpcId, RpcMessage, RpcResponse};
use h7_backend_contract::{
    BackendEvent, EventBody, Level, Line, LineBuffer, LineHandler, Lines, StreamParser, codes,
};

use serde_json::Value;

use crate::contract::{check_turns, model_lines};

/// Every code a backend notice may carry (`h7_backend_contract::codes`).
pub const CODES: [&str; 8] = [
    codes::BAD_LINE,
    codes::TURN_FAILED,
    codes::TURN_STOPPED,
    codes::REFUSED,
    codes::UNSUPPORTED,
    codes::DECLINED,
    codes::BACKEND_ERROR,
    codes::MANIFEST,
];

/// The header of an input and the stream after it.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub split: u8,
    pub seed: u8,
    pub setup: u8,
    pub stream: &'a [u8],
}

impl Input<'_> {
    pub fn read(data: &[u8]) -> Option<Input<'_>> {
        let [split, seed, setup, stream @ ..] = data else {
            return None;
        };
        Some(Input {
            split: *split,
            seed: *seed,
            setup: *setup,
            stream,
        })
    }

    /// The line limit: the default, or small enough that recorded lines
    /// go over it.
    pub fn max_line(&self) -> usize {
        max_line(self.setup)
    }

    /// The bits that pick the parser's options.
    pub fn options(&self) -> u8 {
        (self.setup >> 3) & 3
    }

    /// The stream, after an oversized line when bit 2 asks for one.
    pub fn bytes(&self) -> Vec<u8> {
        let max = self.max_line();
        let mut bytes = Vec::with_capacity(self.stream.len() + max + 8);
        if self.setup & 4 == 4 && max < LineBuffer::DEFAULT_MAX {
            bytes.resize(max + 1 + usize::from(self.seed % 8), b'{');
            if self.seed & 8 == 8 {
                bytes.push(b'\r');
            }
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(self.stream);
        bytes
    }
}

pub fn max_line(setup: u8) -> usize {
    match setup & 3 {
        0 => LineBuffer::DEFAULT_MAX,
        1 => 48,
        2 => 160,
        _ => 400,
    }
}

/// `bytes` split as `split` and `seed` say: whole, in fixed pieces, a
/// byte at a time, around every newline (before it, on it, after it), or
/// in pseudo-random pieces of 1 to 64 bytes.
pub fn chunks(bytes: &[u8], split: u8, seed: u8) -> Vec<&[u8]> {
    match split % 5 {
        0 => vec![bytes],
        1 => bytes.chunks(usize::from(seed).max(1)).collect(),
        2 => bytes.chunks(1).collect(),
        3 => {
            let mut cuts = Vec::new();
            for (at, byte) in bytes.iter().enumerate() {
                if *byte == b'\n' {
                    // Pick which side of the newline to cut on from the seed.
                    match (at + usize::from(seed)) % 3 {
                        0 => cuts.push(at),
                        1 => cuts.push(at + 1),
                        _ => cuts.extend([at, at + 1]),
                    }
                }
            }
            cut(bytes, cuts)
        }
        _ => {
            let mut state = u32::from(seed) | 0x9E37_7900;
            let mut cuts = Vec::new();
            let mut at = 0;
            while at < bytes.len() {
                // xorshift32: a fixed sequence per seed.
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                at += 1 + (state % 64) as usize;
                cuts.push(at);
            }
            cut(bytes, cuts)
        }
    }
}

/// `bytes` cut at the given offsets (sorted, may repeat, may pass the end).
fn cut(bytes: &[u8], cuts: Vec<usize>) -> Vec<&[u8]> {
    let mut pieces = Vec::new();
    let mut from = 0;
    for at in cuts {
        let at = at.min(bytes.len());
        if at > from {
            pieces.push(&bytes[from..at]);
            from = at;
        }
    }
    if from < bytes.len() {
        pieces.push(&bytes[from..]);
    }
    pieces
}

/// What one run of a parser gave.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub events: Vec<BackendEvent>,
    pub replies: Vec<String>,
    pub responses: Vec<RpcResponse>,
}

/// Feeds the pieces, taking replies and responses after each, then ends
/// the stream; a second end must give nothing.
pub fn drive(parser: &mut dyn StreamParser, pieces: &[&[u8]]) -> Run {
    let mut run = Run {
        events: Vec::new(),
        replies: Vec::new(),
        responses: Vec::new(),
    };
    for piece in pieces {
        run.events.extend(parser.feed(piece));
        run.replies.extend(parser.take_replies());
        run.responses.extend(parser.take_responses());
    }
    run.events.extend(parser.finish());
    run.replies.extend(parser.take_replies());
    run.responses.extend(parser.take_responses());
    assert_eq!(parser.finish(), Vec::new(), "a second finish gave events");
    assert!(
        parser.take_replies().is_empty() && parser.take_responses().is_empty(),
        "a second finish gave replies"
    );
    run
}

/// How a line of the stream must be reported: the number of `BAD_LINE`
/// warnings a parser that warns on lines `rejects` gives for `bytes`.
pub fn bad_lines(bytes: &[u8], max: usize, rejects: impl Fn(&str) -> bool) -> usize {
    model_lines(bytes, max)
        .into_iter()
        .filter(|line| match line {
            Line::TooLong { .. } => true,
            Line::Text(text) => rejects(text),
        })
        .count()
}

/// A JSON-RPC parser's verdict on a line: blank lines are skipped,
/// anything else must parse.
pub fn not_json_rpc(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && rpc::parse(line).is_err()
}

/// The checks every backend's events pass.
pub fn check_events(events: &[BackendEvent], mirrors_agents: bool) {
    check_turns(events);
    check_notices(events);
    if mirrors_agents {
        check_agents(events);
    }
}

/// Warnings and errors carry a known code; so does any coded notice.
pub fn check_notices(events: &[BackendEvent]) {
    for (i, event) in events.iter().enumerate() {
        let EventBody::Notice { level, code, .. } = &event.body else {
            continue;
        };
        if matches!(level, Level::Warn | Level::Error) {
            assert!(code.is_some(), "event {i}: a {level:?} without a code");
        }
        if let Some(code) = code {
            assert!(
                CODES.contains(&code.as_str()),
                "event {i}: unknown code {code}"
            );
        }
    }
}

/// An agent's events come after it spawned (under an agent already
/// spawned), and it spawns once.
pub fn check_agents(events: &[BackendEvent]) {
    let mut spawned = HashSet::new();
    for (i, event) in events.iter().enumerate() {
        if let Some(agent) = &event.agent {
            assert!(
                spawned.contains(agent),
                "event {i}: {:?} of {agent:?}, never spawned",
                event.body
            );
        }
        match &event.body {
            EventBody::SubagentSpawned { id, .. } => {
                assert!(
                    spawned.insert(id.clone()),
                    "event {i}: {id:?} spawned twice"
                );
            }
            EventBody::SubagentProgress { id, .. } | EventBody::SubagentFinished { id, .. } => {
                assert!(spawned.contains(id), "event {i}: {id:?} never spawned");
            }
            _ => {}
        }
    }
}

/// Every line a parser writes itself is a JSON-RPC reply, or a request
/// it makes on its own: Codex's parser asks for the model list.
pub fn check_replies(replies: &[String]) {
    for reply in replies {
        assert!(
            matches!(rpc::parse(reply), Ok(RpcMessage::Response { .. }))
                || matches!(
                    rpc::parse(reply),
                    Ok(RpcMessage::Request { method, .. }) if method == "model/list"
                ),
            "not a reply: {reply}"
        );
    }
}

/// Claude Code's parser answers every control request of the CLI at
/// once, but `can_use_tool` and the `h7-PreToolUse` hook callback (H7
/// answers those later: the driver answers a precheck once H7's hooks
/// have decided; every hook is registered here), and writes nothing
/// else: one `control_response` per request, in the order asked, naming
/// the request with the id the CLI wrote (the CLI waits for an answer to
/// that id). A hook callback gets a success or an error, any other
/// request an error.
pub fn check_control_replies(lines: &[Line], replies: &[String]) {
    let asked: Vec<(Value, bool)> = lines
        .iter()
        .filter_map(|line| {
            let Line::Text(text) = line else {
                return None;
            };
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            let value: Value = serde_json::from_str(&lenient(text)).ok()?;
            if value["type"] != "control_request" {
                return None;
            }
            let subtype = value["request"]["subtype"].as_str().unwrap_or_default();
            let precheck =
                subtype == "hook_callback" && value["request"]["callback_id"] == "h7-PreToolUse";
            (subtype != "can_use_tool" && !precheck)
                .then(|| (value["request_id"].clone(), subtype == "hook_callback"))
        })
        .collect();
    assert_eq!(
        replies.len(),
        asked.len(),
        "one answer per control request: asked {asked:?}, answered {replies:?}"
    );
    for (reply, (id, hook)) in replies.iter().zip(&asked) {
        let value: Value = match serde_json::from_str(reply) {
            Ok(value) => value,
            Err(e) => panic!("not JSON ({e}): {reply}"),
        };
        assert_eq!(value["type"], "control_response", "not a reply: {reply}");
        assert_eq!(
            &value["response"]["request_id"], id,
            "the answer names another request: {reply}"
        );
        let subtype = value["response"]["subtype"].as_str();
        if *hook {
            assert!(
                matches!(subtype, Some("success" | "error")),
                "no subtype: {reply}"
            );
        } else {
            assert_eq!(subtype, Some("error"), "not an error answer: {reply}");
        }
    }
}

/// Claude Code's parser's verdict on a line: blank lines are skipped,
/// anything else must be JSON once the surrogate repair has run.
pub fn not_json(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && serde_json::from_str::<Value>(&lenient(line)).is_err()
}

/// Runs `stream` whole and split, with fresh parsers from `make`, and
/// checks both runs; the lines the parser writes are JSON-RPC.
pub fn check_stream<H: LineHandler>(
    input: &Input<'_>,
    make: impl Fn() -> H,
    mirrors_agents: bool,
    rejects: impl Fn(&str) -> bool,
) -> Run {
    check_stream_with(input, make, mirrors_agents, rejects, |_, replies| {
        check_replies(replies)
    })
}

/// [`check_stream`] with the check of the lines the parser writes, given
/// the stream's lines and those written.
pub fn check_stream_with<H: LineHandler>(
    input: &Input<'_>,
    make: impl Fn() -> H,
    mirrors_agents: bool,
    rejects: impl Fn(&str) -> bool,
    check_written: fn(&[Line], &[String]),
) -> Run {
    let bytes = input.bytes();
    let max = input.max_line();
    let whole = drive(&mut Lines::with_max(make(), max), &[&bytes]);
    let pieces = chunks(&bytes, input.split, input.seed);
    let split = drive(&mut Lines::with_max(make(), max), &pieces);
    assert_eq!(
        whole, split,
        "split {} seed {}: the events depend on the split",
        input.split, input.seed
    );
    check_events(&whole.events, mirrors_agents);
    check_written(&model_lines(&bytes, max), &whole.replies);
    let warned = whole
        .events
        .iter()
        .filter(|event| {
            matches!(&event.body, EventBody::Notice { code: Some(code), .. } if code == codes::BAD_LINE)
        })
        .count();
    assert_eq!(
        warned,
        bad_lines(&bytes, max, rejects),
        "max {max}: one BAD_LINE per bad line"
    );
    whole
}

/// Codex: the thread given or learned, and a resumed context.
pub fn codex_lines(data: &[u8]) {
    let Some(input) = Input::read(data) else {
        return;
    };
    let options = input.options();
    let make = || {
        let thread = (options & 1 == 1).then(|| "t".to_owned());
        let context = if options & 2 == 2 { 1000 } else { 0 };
        CodexParser::new(thread, context)
    };
    check_stream(&input, make, true, not_json_rpc);
}

/// ACP: the session given or learned, and whether H7 sent the prompt
/// (id 2, as in the fixture) whose reply ends the turn.
pub fn acp_lines(data: &[u8]) {
    let Some(input) = Input::read(data) else {
        return;
    };
    let options = input.options();
    let make = || {
        let mut parser = AcpParser::new((options & 1 == 1).then(|| "s1".to_owned()));
        if options & 2 == 2 {
            parser.prompt_sent(RpcId::Num(2));
        }
        parser
    };
    check_stream(&input, make, true, not_json_rpc);
}

/// Claude Code 0.6 (`h7_backend_claude::Parser`): a fresh session or one
/// resumed with a context, and with or without the control protocol
/// started (`initialize` sent, every hook registered). The clock is
/// fixed, so the usage limit events do not depend on when a run happens.
pub fn claude06_lines(data: &[u8]) {
    let Some(input) = Input::read(data) else {
        return;
    };
    let options = input.options();
    let make = || {
        let mut parser = if options & 1 == 1 {
            h7_backend_claude::Parser::with_context(1000)
        } else {
            h7_backend_claude::Parser::new()
        };
        parser.set_clock(1_767_225_600_000);
        if options & 2 == 2 {
            let _ = parser.initialize(HookEvent::ALL);
        }
        parser
    };
    check_stream_with(&input, make, true, not_json, check_control_replies);
}
