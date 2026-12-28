//! The 0.5 and 0.6 parsers side by side: the same lines in, the same
//! canonical events and replies out, line by line; and the 0.6 parser as a
//! `StreamParser` (`Lines<Parser>`) against a reference framing of the
//! bytes that feeds 0.5 line by line.

use std::panic::{AssertUnwindSafe, catch_unwind};

use h7_backend_claude::Parser as NewParser;
use h7_backend_contract::{
    BackendEvent, EventBody, LineBuffer, Lines, ParserOptions, StreamParser, opens_turn,
};
use h7_claude::Parser as OldParser;
use serde_json::Value;

use super::canon::{self, Canon};

/// How both parsers are made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ctor {
    /// `Parser::new()`, then `set_clock`.
    New,
    /// `Parser::with_context(n)`, then `set_clock`.
    WithContext(u64),
    /// 0.6: `Parser::with_options(&ParserOptions { context_tokens: n,
    /// now_ms: Some(clock) })`; 0.5: `with_context(n)` and `set_clock`.
    WithOptions(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setup {
    pub ctor: Ctor,
    pub clock: u64,
}

/// Clocks around the fixtures' resets (`limit_rejected.jsonl` resets at
/// 1796593800 and 1797112200, Unix seconds): long before, between, after.
pub const CLOCKS: [u64; 4] = [0, 1_796_000_000_000, 1_796_600_000_000, 1_900_000_000_000];

pub const CTORS: [Ctor; 4] = [
    Ctor::New,
    Ctor::WithContext(0),
    Ctor::WithContext(123_456),
    Ctor::WithOptions(98_765),
];

/// Every constructor at every clock.
pub fn setups() -> Vec<Setup> {
    CTORS
        .iter()
        .flat_map(|&ctor| CLOCKS.iter().map(move |&clock| Setup { ctor, clock }))
        .collect()
}

impl Setup {
    pub fn old(self) -> OldParser {
        let mut parser = match self.ctor {
            Ctor::New => OldParser::new(),
            Ctor::WithContext(n) | Ctor::WithOptions(n) => OldParser::with_context(n),
        };
        parser.set_clock(self.clock);
        parser
    }

    pub fn new_parser(self) -> NewParser {
        match self.ctor {
            Ctor::New => {
                let mut parser = NewParser::new();
                parser.set_clock(self.clock);
                parser
            }
            Ctor::WithContext(n) => {
                let mut parser = NewParser::with_context(n);
                parser.set_clock(self.clock);
                parser
            }
            Ctor::WithOptions(n) => NewParser::with_options(&ParserOptions {
                context_tokens: n,
                now_ms: Some(self.clock),
                session_id: None,
            }),
        }
    }
}

/// Whether this build of the 0.6 parser mirrors subagents (Plan 6A Task
/// 15): a `Task` call then spawns a child.
pub fn has_t15() -> bool {
    let probe = r#"{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"toolu_probe","name":"Task","input":{"description":"d","prompt":"p"}}]},"parent_tool_use_id":null}"#;
    (NewParser::new().line(probe).iter())
        .any(|e| matches!(e.body, EventBody::SubagentSpawned { .. }))
}

fn guarded<T>(who: &str, line: &str, run: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(run)).map_err(|panic| {
        let why = (panic.downcast_ref::<String>().cloned())
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        format!("{who} panicked ({why}) on line {}", cut(line))
    })
}

fn cut(line: &str) -> String {
    let mut text: String = line.chars().take(300).collect();
    if text.len() < line.len() {
        text.push_str("...");
    }
    format!("{text:?}")
}

/// Both parsers fed line by line.
pub struct Pair {
    pub old: OldParser,
    pub new: NewParser,
    pub canon: Canon,
}

impl Pair {
    pub fn new(setup: Setup, t15: bool) -> Pair {
        Pair {
            old: setup.old(),
            new: setup.new_parser(),
            canon: Canon::new(t15),
        }
    }

    /// Feeds `line` to both; an error says how they differ.
    pub fn line(&mut self, line: &str) -> Result<(), String> {
        let old = guarded("0.5", line, || self.old.line(line))?;
        let new = guarded("0.6", line, || self.new.line(line))?;
        let mut old: Vec<Value> = old.iter().map(|e| self.canon.old(e)).collect();
        let new_canon: Vec<Value> = new.iter().filter_map(|e| self.canon.new_event(e)).collect();
        self.canon.replaced_task_ends(&mut old, &new_canon);
        if let Some(violation) = self.canon.violations.first() {
            return Err(format!(
                "0.6 broke a rule: {violation}\non line {}",
                cut(line)
            ));
        }
        if old != new_canon {
            return Err(format!(
                "events differ on line {}:\n{}",
                cut(line),
                canon::explain(&old, &new_canon)
            ));
        }
        let (mut old_replies, new_replies) = (self.old.take_replies(), self.new.take_replies());
        for _ in 0..canon::reply_ids_05(line, &mut old_replies) {
            self.canon.fold("control_reply_id");
        }
        if old_replies != new_replies {
            return Err(format!(
                "replies differ on line {}:\n 0.5: {old_replies:?}\n 0.6: {new_replies:?}",
                cut(line)
            ));
        }
        Ok(())
    }

    /// Feeds every line; the first difference, with its line number.
    pub fn lines<'a>(&mut self, lines: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
        for (n, line) in lines.into_iter().enumerate() {
            self.line(line)
                .map_err(|e| format!("line {}: {e}", n + 1))?;
        }
        Ok(())
    }
}

/// What the reference framing makes of `bytes`: what `LineBuffer` should
/// cut, written independently of it. A line ends at `\n`; one `\r` before
/// it goes; invalid UTF-8 becomes U+FFFD; over `max` bytes it is dropped.
pub enum RefLine {
    Text(String),
    TooLong,
}

pub fn reference_lines(bytes: &[u8], max: usize) -> Vec<RefLine> {
    let mut out = Vec::new();
    let mut rest = bytes;
    loop {
        let (piece, more) = match rest.iter().position(|b| *b == b'\n') {
            Some(at) => (&rest[..at], Some(&rest[at + 1..])),
            None => (rest, None),
        };
        if more.is_none() && piece.is_empty() {
            break;
        }
        let piece = piece.strip_suffix(b"\r").unwrap_or(piece);
        out.push(if piece.len() > max {
            RefLine::TooLong
        } else {
            RefLine::Text(String::from_utf8_lossy(piece).into_owned())
        });
        match more {
            Some(more) => rest = more,
            None => break,
        }
    }
    out
}

/// Checks where the turn gate put `TurnStarted`s, with a model of its rule
/// written here: one before the first main-agent event that opens a turn
/// while none is open, none anywhere else.
fn check_turn_starts(events: &[BackendEvent]) -> Result<(), String> {
    let mut open = false;
    let main: Vec<&EventBody> = (events.iter())
        .filter(|e| e.agent.is_none())
        .map(|e| &e.body)
        .collect();
    for (i, body) in main.iter().enumerate() {
        match body {
            EventBody::TurnStarted => {
                if open {
                    return Err(format!("a second TurnStarted at main event #{i}"));
                }
                match main.get(i + 1) {
                    Some(next) if opens_turn(next) => {}
                    next => {
                        return Err(format!(
                            "TurnStarted at main event #{i} not followed by one that opens a turn: {next:?}"
                        ));
                    }
                }
                open = true;
            }
            body => {
                if !open && opens_turn(body) {
                    return Err(format!(
                        "main event #{i} opens a turn with no TurnStarted: {body:?}"
                    ));
                }
                if matches!(body, EventBody::TurnEnded { .. }) {
                    open = false;
                }
            }
        }
    }
    Ok(())
}

/// Feeds `bytes` to 0.6 as a `Lines<Parser>` cut at `cuts` (offsets, any
/// order, out of range ones ignored), with line limit `max`, and to 0.5
/// through the reference framing; compares the canonical events and the
/// replies.
pub fn stream(
    bytes: &[u8],
    cuts: &[usize],
    max: usize,
    setup: Setup,
    t15: bool,
) -> Result<(), String> {
    let mut canon = Canon::new(t15);
    // 0.5 through the reference framing.
    let mut old = setup.old();
    let mut expected = Vec::new();
    let mut old_replies = Vec::new();
    for line in reference_lines(bytes, max) {
        match line {
            RefLine::Text(text) => {
                let events = guarded("0.5", &text, || old.line(&text))?;
                expected.extend(events.iter().map(|e| canon.old(e)));
                let mut replies = old.take_replies();
                for _ in 0..canon::reply_ids_05(&text, &mut replies) {
                    canon.fold("control_reply_id");
                }
                old_replies.extend(replies);
            }
            RefLine::TooLong => expected.push(canon::oversized()),
        }
    }
    // 0.6 as a stream parser.
    let mut parser = Lines::with_max(setup.new_parser(), max);
    let mut cuts: Vec<usize> = cuts
        .iter()
        .copied()
        .filter(|&c| c > 0 && c < bytes.len())
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut events = Vec::new();
    let mut new_replies = Vec::new();
    let mut from = 0;
    for to in cuts.into_iter().chain([bytes.len()]) {
        let piece = &bytes[from..to];
        events.extend(guarded("0.6 Lines::feed", "<chunk>", || {
            parser.feed(piece)
        })?);
        new_replies.extend(StreamParser::take_replies(&mut parser));
        from = to;
    }
    events.extend(guarded("0.6 Lines::finish", "<end>", || parser.finish())?);
    new_replies.extend(StreamParser::take_replies(&mut parser));
    check_turn_starts(&events)?;
    let got: Vec<Value> = events.iter().filter_map(|e| canon.new_event(e)).collect();
    canon.replaced_task_ends(&mut expected, &got);
    if let Some(violation) = canon.violations.first() {
        return Err(format!("0.6 stream broke a rule: {violation}"));
    }
    if expected != got {
        return Err(format!(
            "stream events differ:\n{}",
            canon::explain(&expected, &got)
        ));
    }
    if old_replies != new_replies {
        return Err(format!(
            "stream replies differ:\n 0.5: {old_replies:?}\n 0.6: {new_replies:?}"
        ));
    }
    Ok(())
}

/// The default line limit, for callers that do not test the limit.
pub const MAX: usize = LineBuffer::DEFAULT_MAX;
