//! The backend contract suite: the rules every [`StreamParser`] keeps,
//! checked over a backend's fixtures and inputs made from them. Run it with
//! [`backend_contract_suite!`](crate::backend_contract_suite).

use std::collections::BTreeSet;

use crate::rpc::{self, RpcResponse};
use crate::{AgentId, BackendEvent, EventBody, Level, LineBuffer, ParserOptions, StreamParser};
use crate::{TurnStatus, codes, opens_turn};

/// What a parser does when the output ends with a turn open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eof {
    /// It ends the turn: a [`codes::TURN_FAILED`] notice, then `TurnEnded`
    /// with status `Failed`.
    FailsOpenTurn,
    /// It ends no turn; the runtime fails it.
    LeftToRuntime,
}

/// Everything a parser gave for one input.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub events: Vec<BackendEvent>,
    pub replies: Vec<String>,
    pub responses: Vec<RpcResponse>,
}

impl Output {
    fn drain(&mut self, parser: &mut dyn StreamParser) {
        self.replies.extend(parser.take_replies());
        self.responses.extend(parser.take_responses());
    }
}

/// Feeds `pieces` in order, then ends the output.
pub fn run(parser: &mut dyn StreamParser, pieces: &[&[u8]]) -> Output {
    let mut out = Output::default();
    for piece in pieces {
        out.events.extend(parser.feed(piece));
        out.drain(parser);
    }
    out.events.extend(parser.finish());
    out.drain(parser);
    out
}

/// The line a parser must report as one `BAD_LINE` warning.
pub const SUITE_JUNK: &[u8] = b"\x01 this line is not what any backend writes \x02";

/// Chunk sizes every input is also fed in.
const CHUNKS: [usize; 5] = [1, 2, 3, 7, 64];
/// At most this many cut points of a fixture are tried for end-of-output rules.
const MAX_CUTS: usize = 64;

/// Makes a parser for one session.
pub type MakeParser = fn(&ParserOptions) -> Box<dyn StreamParser>;
/// Makes a parser for one session with the line limit given.
pub type MakeLimitedParser = fn(&ParserOptions, usize) -> Box<dyn StreamParser>;

/// One backend's suite. [`backend_contract_suite!`](crate::backend_contract_suite)
/// builds it and runs each rule as its own test.
pub struct Suite {
    /// A new parser for one session.
    pub make: MakeParser,
    /// A new parser with the line limit given, if the backend can make one;
    /// else oversized lines are checked at [`LineBuffer::DEFAULT_MAX`].
    pub oversize: Option<MakeLimitedParser>,
    /// Recorded or scripted outputs of the backend: name, bytes.
    pub fixtures: Vec<(String, Vec<u8>)>,
    pub eof: Eof,
}

impl Suite {
    fn options() -> ParserOptions {
        ParserOptions {
            now_ms: Some(1_800_000_000_000),
            ..ParserOptions::default()
        }
    }

    fn parser(&self) -> Box<dyn StreamParser> {
        (self.make)(&Suite::options())
    }

    fn whole(&self, bytes: &[u8]) -> Output {
        run(&mut *self.parser(), &[bytes])
    }

    /// The fixtures, and inputs made from them: CRLF endings, no last
    /// newline, a junk line first, empty output and a junk line alone.
    fn inputs(&self) -> Vec<(String, Vec<u8>)> {
        let mut inputs = self.fixtures.clone();
        for (name, bytes) in &self.fixtures {
            inputs.push((format!("{name} (crlf)"), crlf(bytes)));
            if let Some(cut) = bytes.strip_suffix(b"\n") {
                let cut = cut.strip_suffix(b"\r").unwrap_or(cut);
                inputs.push((format!("{name} (no last newline)"), cut.to_vec()));
            }
            inputs.push((format!("junk + {name}"), insert_line(bytes, 0, SUITE_JUNK)));
        }
        inputs.push(("empty".into(), Vec::new()));
        inputs.push(("junk".into(), line(SUITE_JUNK)));
        inputs
    }

    /// The fixtures, and each with CRLF endings.
    fn with_crlf(&self) -> Vec<(String, Vec<u8>)> {
        let mut inputs = self.fixtures.clone();
        for (name, bytes) in &self.fixtures {
            inputs.push((format!("{name} (crlf)"), crlf(bytes)));
        }
        inputs
    }

    /// Events, replies and responses are the same however the output is
    /// split: whole, in chunks of 1, 2, 3, 7 and 64 bytes, and cut just
    /// before and just after every newline.
    pub fn chunking_never_changes_the_output(&self) {
        for (name, bytes) in self.inputs() {
            let whole = self.whole(&bytes);
            for size in CHUNKS {
                let pieces: Vec<&[u8]> = bytes.chunks(size).collect();
                let got = run(&mut *self.parser(), &pieces);
                assert_eq!(got, whole, "{name}: fed in chunks of {size}");
            }
            for before in [false, true] {
                let pieces = split_at_newlines(&bytes, before);
                let got = run(&mut *self.parser(), &pieces);
                let at = if before { "before" } else { "after" };
                assert_eq!(got, whole, "{name}: cut {at} every newline");
            }
        }
    }

    /// One `TurnStarted` per turn, `TurnEnded` only inside one, turn content
    /// only inside one, and turn starts and ends only of the main agent.
    pub fn turns_are_bracketed(&self) {
        for (name, bytes) in self.inputs() {
            if let Some(why) = check_turns(&self.whole(&bytes).events) {
                panic!("{name}: {why}");
            }
        }
    }

    /// A junk line is exactly one `BAD_LINE` warning, and the lines after it
    /// still parse as they would without it.
    pub fn a_junk_line_is_one_bad_line_and_the_next_line_still_parses(&self) {
        for (name, bytes) in [("alone", line(SUITE_JUNK)), ("last", SUITE_JUNK.to_vec())] {
            assert_one_bad_line(&self.whole(&bytes), &format!("junk line {name}"));
        }
        for (name, bytes) in &self.fixtures {
            let base = self.whole(bytes);
            let lines = bytes.iter().filter(|b| **b == b'\n').count();
            for at in [0, 1, lines + 1] {
                let with = self.whole(&insert_line(bytes, at, SUITE_JUNK));
                assert_one_more_bad_line(&base, &with, &format!("{name}: junk at line {at}"));
            }
        }
    }

    /// Blank and whitespace-only lines are skipped: a fixture with them
    /// before, between and after its lines gives what the fixture gives.
    pub fn blank_lines_are_skipped(&self) {
        for (name, bytes) in &self.fixtures {
            let got = self.whole(&with_blank_lines(bytes));
            assert_eq!(got, self.whole(bytes), "{name}: with blank lines");
        }
    }

    /// A line over the limit is exactly one `BAD_LINE` warning, and the
    /// stream goes on as if it was not there.
    pub fn an_oversized_line_is_one_bad_line_and_the_stream_recovers(&self) {
        let longest = self
            .fixtures
            .iter()
            .flat_map(|(_, bytes)| bytes.split(|b| *b == b'\n'))
            .map(|line| line.strip_suffix(b"\r").unwrap_or(line).len())
            .max()
            .unwrap_or(0);
        let small = longest.max(64);
        let (max, fixtures) = match self.oversize {
            Some(_) => (small, &self.fixtures[..]),
            None => (
                LineBuffer::DEFAULT_MAX,
                &self.fixtures[..self.fixtures.len().min(1)],
            ),
        };
        let make = || match self.oversize {
            Some(oversize) => oversize(&Suite::options(), max),
            None => self.parser(),
        };
        let long = vec![b'x'; max + 1];
        for (name, bytes) in [("alone", line(&long)), ("last", long.clone())] {
            assert_one_bad_line(
                &run(&mut *make(), &[&bytes[..]]),
                &format!("long line {name}"),
            );
        }
        for (name, bytes) in fixtures {
            let base = run(&mut *make(), &[&bytes[..]]);
            let with = run(&mut *make(), &[&insert_line(bytes, 0, &long)[..]]);
            assert_one_more_bad_line(&base, &with, &format!("{name}: long line first"));
        }
    }

    /// Every warning and error notice carries a code from [`codes::ALL`].
    pub fn every_warning_and_error_carries_a_known_code(&self) {
        for (name, bytes) in self.inputs() {
            for event in self.whole(&bytes).events {
                if let EventBody::Notice {
                    level, code, text, ..
                } = &event.body
                    && *level != Level::Info
                {
                    let known = code.as_deref().is_some_and(|c| codes::ALL.contains(&c));
                    assert!(known, "{name}: {level:?} notice {text:?} has code {code:?}");
                }
            }
        }
    }

    /// A subagent's events, and the progress, usage and finish that name
    /// it, come only after its `SubagentSpawned`; it finishes at most once.
    pub fn subagent_events_follow_their_spawn(&self) {
        for (name, bytes) in self.inputs() {
            if let Some(why) = check_subagents(&self.whole(&bytes).events) {
                panic!("{name}: {why}");
            }
        }
    }

    /// Once the output has ended, ending it again gives nothing.
    pub fn a_second_finish_gives_nothing(&self) {
        for (name, bytes) in self.inputs() {
            let mut parser = self.parser();
            run(&mut *parser, &[&bytes[..]]);
            let mut again = Output {
                events: parser.finish(),
                ..Output::default()
            };
            again.drain(&mut *parser);
            assert_eq!(again, Output::default(), "{name}: second finish");
        }
    }

    /// No output gives no events, replies or responses.
    pub fn empty_input_gives_nothing(&self) {
        assert_eq!(run(&mut *self.parser(), &[]), Output::default(), "no feed");
        assert_eq!(
            run(&mut *self.parser(), &[&b""[..]]),
            Output::default(),
            "empty feed"
        );
    }

    /// Output that ends between turns ends with nothing more said, also
    /// when the last line was an event that opens no turn.
    pub fn finish_with_no_turn_open_says_nothing(&self) {
        for (name, bytes) in &self.with_crlf() {
            for cut in cuts(bytes) {
                let mut parser = self.parser();
                let fed = parser.feed(&bytes[..cut]);
                parser.take_replies();
                parser.take_responses();
                if turn_open(&fed) {
                    continue;
                }
                let mut end = Output {
                    events: parser.finish(),
                    ..Output::default()
                };
                end.drain(&mut *parser);
                assert_eq!(end, Output::default(), "{name}: ended at byte {cut}");
            }
        }
    }

    /// Output that ends mid-turn: under [`Eof::FailsOpenTurn`] the turn ends
    /// `Failed` with a `TURN_FAILED` notice; under [`Eof::LeftToRuntime`]
    /// no turn ends.
    pub fn output_ending_mid_turn_ends_as_declared(&self) {
        let mut checked = 0;
        for (name, bytes) in &self.with_crlf() {
            for cut in cuts(bytes) {
                let mut parser = self.parser();
                let fed = parser.feed(&bytes[..cut]);
                if !turn_open(&fed) {
                    continue;
                }
                checked += 1;
                let end = parser.finish();
                let at = format!("{name}: ended at byte {cut}: {end:?}");
                let ended = end
                    .iter()
                    .rev()
                    .find(|e| e.agent.is_none() && matches!(e.body, EventBody::TurnEnded { .. }));
                match self.eof {
                    Eof::FailsOpenTurn => {
                        let failed = matches!(
                            ended.map(|e| &e.body),
                            Some(EventBody::TurnEnded {
                                status: TurnStatus::Failed,
                                ..
                            })
                        );
                        assert!(failed, "{at}: the turn did not end Failed");
                        let noticed = end.iter().any(|e| {
                            matches!(&e.body, EventBody::Notice { code: Some(c), .. }
                                if c == codes::TURN_FAILED)
                        });
                        assert!(noticed, "{at}: no TURN_FAILED notice");
                        let mut all = fed;
                        all.extend(end);
                        assert!(!turn_open(&all), "{at}: a turn is still open");
                    }
                    Eof::LeftToRuntime => {
                        assert!(ended.is_none(), "{at}: the parser ended the turn");
                    }
                }
            }
        }
        if !self.fixtures.is_empty() {
            assert!(checked > 0, "no fixture leaves a turn open at any line");
        }
    }

    /// Every line the parser writes back is one line of valid JSON-RPC.
    pub fn every_reply_is_one_line_of_json_rpc(&self) {
        for (name, bytes) in self.inputs() {
            for reply in self.whole(&bytes).replies {
                assert!(
                    !reply.contains(['\n', '\r']),
                    "{name}: reply {reply:?} is more than one line"
                );
                assert!(
                    rpc::parse(&reply).is_ok(),
                    "{name}: reply {reply:?} is not JSON-RPC"
                );
            }
        }
    }
}

fn line(text: &[u8]) -> Vec<u8> {
    let mut bytes = text.to_vec();
    bytes.push(b'\n');
    bytes
}

/// `bytes` with a blank line first and a whitespace-only line after each
/// of its lines.
fn with_blank_lines(bytes: &[u8]) -> Vec<u8> {
    let mut out = b"\n".to_vec();
    for piece in bytes.split_inclusive(|b| *b == b'\n') {
        out.extend_from_slice(piece);
        if piece.ends_with(b"\n") {
            out.extend_from_slice(b" \t \r\n");
        }
    }
    out
}

/// `bytes` with `\n` endings made `\r\n` (those that are not already).
fn crlf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 16);
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' && (i == 0 || bytes[i - 1] != b'\r') {
            out.push(b'\r');
        }
        out.push(*b);
    }
    out
}

/// `bytes` with `text` as a line before line `at` (counted from 0; past
/// the last line it goes last).
fn insert_line(bytes: &[u8], at: usize, text: &[u8]) -> Vec<u8> {
    let mut starts = vec![0];
    starts.extend(
        bytes
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| i + 1)
            .filter(|start| *start < bytes.len()),
    );
    let mut out = Vec::with_capacity(bytes.len() + text.len() + 2);
    match starts.get(at) {
        Some(&start) if !bytes.is_empty() => {
            out.extend_from_slice(&bytes[..start]);
            out.extend_from_slice(&line(text));
            out.extend_from_slice(&bytes[start..]);
        }
        _ => {
            out.extend_from_slice(bytes);
            if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                out.push(b'\n');
            }
            out.extend_from_slice(&line(text));
        }
    }
    out
}

/// `bytes` cut just after (or just before) every newline.
fn split_at_newlines(bytes: &[u8], before: bool) -> Vec<&[u8]> {
    let mut pieces = Vec::new();
    let mut from = 0;
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            let to = if before { i } else { i + 1 };
            pieces.push(&bytes[from..to]);
            from = to;
        }
    }
    pieces.push(&bytes[from..]);
    pieces
}

/// The ends of lines of `bytes` to cut the output at: every one, or at
/// most [`MAX_CUTS`] spread evenly (always the last).
fn cuts(bytes: &[u8]) -> Vec<usize> {
    let ends: Vec<usize> = bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i + 1)
        .collect();
    if ends.len() <= MAX_CUTS {
        return ends;
    }
    let mut picked: Vec<usize> = (0..MAX_CUTS)
        .map(|k| ends[k * (ends.len() - 1) / (MAX_CUTS - 1)])
        .collect();
    picked.dedup();
    picked
}

/// Whether a main-agent turn is open after `events`.
fn turn_open(events: &[BackendEvent]) -> bool {
    let mut open = false;
    for event in events.iter().filter(|e| e.agent.is_none()) {
        match event.body {
            EventBody::TurnStarted => open = true,
            EventBody::TurnEnded { .. } => open = false,
            _ => {}
        }
    }
    open
}

fn is_bad_line(event: &BackendEvent) -> bool {
    matches!(&event.body, EventBody::Notice { level: Level::Warn, code: Some(code), .. }
        if code == codes::BAD_LINE)
}

fn assert_one_bad_line(out: &Output, what: &str) {
    assert!(
        out.events.len() == 1 && is_bad_line(&out.events[0]),
        "{what}: want one BAD_LINE warning, got {:?}",
        out.events
    );
    assert!(out.replies.is_empty(), "{what}: replies {:?}", out.replies);
    assert!(
        out.responses.is_empty(),
        "{what}: responses {:?}",
        out.responses
    );
}

/// `with` is `base` and one more `BAD_LINE` warning.
fn assert_one_more_bad_line(base: &Output, with: &Output, what: &str) {
    assert_eq!(with.replies, base.replies, "{what}: replies");
    assert_eq!(with.responses, base.responses, "{what}: responses");
    let found = (0..with.events.len()).any(|i| {
        is_bad_line(&with.events[i]) && {
            let mut rest = with.events.clone();
            rest.remove(i);
            rest == base.events
        }
    });
    assert!(
        found,
        "{what}: want the events without the line and one BAD_LINE warning\n\
         without: {:?}\nwith: {:?}",
        base.events, with.events
    );
}

/// The first rule `events` break, if any.
fn check_turns(events: &[BackendEvent]) -> Option<String> {
    let mut open = false;
    for (i, event) in events.iter().enumerate() {
        let bracket = matches!(
            event.body,
            EventBody::TurnStarted | EventBody::TurnEnded { .. }
        );
        if let Some(agent) = &event.agent {
            if bracket {
                return Some(format!(
                    "event {i}: subagent {} has a turn bracket",
                    agent.0
                ));
            }
            continue;
        }
        match event.body {
            EventBody::TurnStarted if open => {
                return Some(format!("event {i}: a second TurnStarted in one turn"));
            }
            EventBody::TurnStarted => open = true,
            EventBody::TurnEnded { .. } if !open => {
                return Some(format!("event {i}: TurnEnded with no turn open"));
            }
            EventBody::TurnEnded { .. } => open = false,
            ref body if opens_turn(body) && !open => {
                return Some(format!(
                    "event {i}: turn content with no turn open: {body:?}"
                ));
            }
            _ => {}
        }
    }
    None
}

/// The first rule `events` break, if any.
fn check_subagents(events: &[BackendEvent]) -> Option<String> {
    let mut spawned: BTreeSet<AgentId> = BTreeSet::new();
    let mut finished: BTreeSet<AgentId> = BTreeSet::new();
    for (i, event) in events.iter().enumerate() {
        if let Some(agent) = &event.agent
            && !spawned.contains(agent)
        {
            return Some(format!("event {i}: subagent {} before its spawn", agent.0));
        }
        match &event.body {
            EventBody::SubagentSpawned { id, .. } => {
                spawned.insert(id.clone());
            }
            EventBody::SubagentProgress { id, .. } if !spawned.contains(id) => {
                return Some(format!("event {i}: progress of {} before its spawn", id.0));
            }
            EventBody::SubagentUsage { id, .. } if !spawned.contains(id) => {
                return Some(format!("event {i}: usage of {} before its spawn", id.0));
            }
            EventBody::SubagentFinished { id, .. } => {
                if !spawned.contains(id) {
                    return Some(format!("event {i}: {} finished before its spawn", id.0));
                }
                if !finished.insert(id.clone()) {
                    return Some(format!("event {i}: {} finished twice", id.0));
                }
            }
            _ => {}
        }
    }
    None
}

/// Runs the backend contract suite as one `#[test]` per rule, in a module
/// named `$suite`.
///
/// ```ignore
/// h7_backend_contract::backend_contract_suite!(
///     codex_contract,
///     make = |options: &ParserOptions| -> Box<dyn StreamParser> {
///         Box::new(Lines::new(CodexParser::new(options)))
///     },
///     fixtures = [
///         ("turn", include_bytes!("fixtures/codex-0.178.0/turn.jsonl")),
///         ("question", include_bytes!("fixtures/codex-0.178.0/question.jsonl")),
///     ],
///     eof = Eof::LeftToRuntime,
///     // Optional: a parser with a small line limit, for the oversized line rule.
///     oversize = |options: &ParserOptions, max: usize| -> Box<dyn StreamParser> {
///         Box::new(Lines::with_max(CodexParser::new(options), max))
///     },
/// );
/// ```
///
/// `make` and `oversize` are closures that capture nothing. A fixture's
/// bytes are anything that is `AsRef<[u8]>`. The module imports the
/// caller's module (`use super::*`), `Eof`, `ParserOptions` and
/// `StreamParser`.
#[macro_export]
macro_rules! backend_contract_suite {
    (
        $suite:ident,
        make = $make:expr,
        fixtures = [$(($name:expr, $bytes:expr)),* $(,)?],
        eof = $eof:expr
        $(, oversize = $oversize:expr)?
        $(,)?
    ) => {
        #[cfg(test)]
        #[allow(clippy::unwrap_used, clippy::expect_used, unused_imports)]
        mod $suite {
            use super::*;
            use $crate::testing::Eof;
            use $crate::{ParserOptions, StreamParser};

            fn suite() -> $crate::testing::Suite {
                let make: $crate::testing::MakeParser = $make;
                $crate::testing::Suite {
                    make,
                    oversize: $crate::__backend_contract_oversize!($($oversize)?),
                    fixtures: ::std::vec![$((
                        ::std::string::String::from($name),
                        ::std::convert::AsRef::<[u8]>::as_ref(&$bytes).to_vec(),
                    )),*],
                    eof: $eof,
                }
            }

            #[test]
            fn chunking_never_changes_the_output() {
                suite().chunking_never_changes_the_output();
            }

            #[test]
            fn turns_are_bracketed() {
                suite().turns_are_bracketed();
            }

            #[test]
            fn a_junk_line_is_one_bad_line_and_the_next_line_still_parses() {
                suite().a_junk_line_is_one_bad_line_and_the_next_line_still_parses();
            }

            #[test]
            fn blank_lines_are_skipped() {
                suite().blank_lines_are_skipped();
            }

            #[test]
            fn an_oversized_line_is_one_bad_line_and_the_stream_recovers() {
                suite().an_oversized_line_is_one_bad_line_and_the_stream_recovers();
            }

            #[test]
            fn every_warning_and_error_carries_a_known_code() {
                suite().every_warning_and_error_carries_a_known_code();
            }

            #[test]
            fn subagent_events_follow_their_spawn() {
                suite().subagent_events_follow_their_spawn();
            }

            #[test]
            fn a_second_finish_gives_nothing() {
                suite().a_second_finish_gives_nothing();
            }

            #[test]
            fn empty_input_gives_nothing() {
                suite().empty_input_gives_nothing();
            }

            #[test]
            fn finish_with_no_turn_open_says_nothing() {
                suite().finish_with_no_turn_open_says_nothing();
            }

            #[test]
            fn output_ending_mid_turn_ends_as_declared() {
                suite().output_ending_mid_turn_ends_as_declared();
            }

            #[test]
            fn every_reply_is_one_line_of_json_rpc() {
                suite().every_reply_is_one_line_of_json_rpc();
            }
        }
    };
}

/// The `oversize` argument of [`backend_contract_suite!`](crate::backend_contract_suite).
#[doc(hidden)]
#[macro_export]
macro_rules! __backend_contract_oversize {
    () => {
        ::std::option::Option::None
    };
    ($oversize:expr) => {{
        let oversize: $crate::testing::MakeLimitedParser = $oversize;
        ::std::option::Option::Some(oversize)
    }};
}
