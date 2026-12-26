//! Differential tests of the Codex port: 0.5's `h7-codex` mapper (with
//! 0.5's own JSON-RPC reader, `h7_backend::rpc::Peer`) is the oracle, and
//! 0.6's `h7-backend-codex` must give the same events and replies on the
//! recorded fixtures, on every mutation of their lines, and on generated
//! codex-shaped lines. Both sides go through one canonical form
//! (`diff_05/normalize.rs`); every difference the plan intends is an entry
//! of `normalize::KNOWN_DIVERGENCES`, anything else fails.
//!
//! Not covered: Codex collaboration subagents (Plan 6A Task 11, not on
//! `core-0.6` yet). Every test here is heavy and runs nightly only
//! (`#[ignore = "nightly"]`); the proptest cases follow `PROPTEST_CASES`
//! (default 32, nightly 20000).

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "diff_05/mutate.rs"]
mod mutate;
#[path = "diff_05/normalize.rs"]
mod normalize;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Cursor, sink};
use std::panic::{AssertUnwindSafe, catch_unwind};

use h7_backend::rpc::{Id, Incoming, Options, Peer};
use h7_backend_codex::CodexParser;
use h7_backend_contract::rpc::RpcId;
use h7_backend_contract::{BackendEvent, EventBody, LineBuffer, Lines, StreamParser};
use mutate::Op;
use proptest::prelude::*;
use serde_json::{Value, json};

const TURN: &[u8] = include_bytes!("fixtures/codex-0.178.0/turn.jsonl");
const QUESTION: &[u8] = include_bytes!("fixtures/codex-0.178.0/question.jsonl");
const FIXTURES: &[(&str, &[u8])] = &[("turn.jsonl", TURN), ("question.jsonl", QUESTION)];
/// The fixtures' thread.
const THREAD: &str = "t";
const COMMAND_APPROVAL: &str = "item/commandExecution/requestApproval";
const FILE_APPROVAL: &str = "item/fileChange/requestApproval";

/// A fixture's lines, without their line ends.
fn lines_of(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .split('\n')
        .map(|line| line.trim_end_matches('\r').to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

/// 0.5's request id as the contract's (plan-6a:100: same variants).
fn rpc_id(id: &Id) -> RpcId {
    match id {
        Id::Num(n) => RpcId::Num(*n),
        Id::Str(s) => RpcId::Str(s.clone()),
    }
}

/// A tiny deterministic generator for chunk sizes.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn chunks(&mut self, max: usize) -> Vec<usize> {
        (0..1 + self.below(8))
            .map(|_| 1 + self.below(max))
            .collect()
    }
}

// ---- (a) the two mappers, message by message ----

/// One JSON-RPC message, split in the test: what the mappers take.
enum Split {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
}

fn split(line: &str) -> Option<Split> {
    let value: Value = serde_json::from_str(line).ok()?;
    let fields = value.as_object()?;
    let method = fields.get("method")?.as_str()?.to_owned();
    let params = fields.get("params").cloned().unwrap_or(Value::Null);
    Some(match fields.get("id") {
        Some(id) => Split::Request {
            id: id.clone(),
            method,
            params,
        },
        None => Split::Notification { method, params },
    })
}

/// The canonical events of both mappers for each message of `bytes`.
fn mapper_diff(bytes: &[u8]) -> Vec<(String, Vec<Value>, Vec<Value>)> {
    let mut old = h7_codex::Mapper::new();
    let mut new = h7_backend_codex::Mapper::new();
    let mut out = Vec::new();
    for line in lines_of(bytes) {
        let Some(message) = split(&line) else {
            continue;
        };
        let (old_events, new_events) = match message {
            Split::Notification { method, params } => (
                old.notification(&method, &params),
                new.notification(&method, &params),
            ),
            Split::Request { id, method, params } => {
                let Ok(id) = serde_json::from_value::<Id>(id) else {
                    continue;
                };
                (
                    vec![old.request(&id, &method, &params)],
                    vec![new.request(&rpc_id(&id), &method, &params)],
                )
            }
        };
        let new_events: Vec<BackendEvent> =
            new_events.into_iter().map(BackendEvent::main).collect();
        out.push((
            line,
            normalize::old_all(&old_events),
            normalize::new_all(&new_events),
        ));
    }
    out
}

#[test]
#[ignore = "nightly"]
fn both_mappers_agree_on_every_fixture_message() {
    for (name, bytes) in FIXTURES {
        let diff = mapper_diff(bytes);
        assert_eq!(
            diff.len(),
            lines_of(bytes).len(),
            "{name}: every line is a message"
        );
        for (line, old, new) in &diff {
            assert_eq!(old, new, "{name}: {line}");
        }
        assert!(diff.iter().any(|(_, old, _)| !old.is_empty()), "{name}");
    }
}

// ---- (b) the 0.6 stream parser against the 0.5 mapper stream ----

fn replay_06(thread: Option<&str>, bytes: &[u8], chunks: &[usize]) -> Vec<BackendEvent> {
    let mut parser = Lines::new(CodexParser::new(thread.map(str::to_owned), 0));
    let mut events = Vec::new();
    let mut rest = bytes;
    for size in chunks.iter().cycle() {
        if rest.is_empty() {
            break;
        }
        let (piece, tail) = rest.split_at((*size).clamp(1, rest.len()));
        events.extend(parser.feed(piece));
        rest = tail;
    }
    events.extend(parser.finish());
    events
}

#[test]
#[ignore = "nightly"]
fn the_stream_parser_gives_the_05_mapper_stream_however_the_bytes_are_cut() {
    for (seed, (name, bytes)) in FIXTURES.iter().enumerate() {
        let expected: Vec<Value> = mapper_diff(bytes)
            .into_iter()
            .flat_map(|(_, old, _)| old)
            .collect();
        let one_shot = replay_06(Some(THREAD), bytes, &[bytes.len()]);
        normalize::check_turns(&one_shot).unwrap();
        assert_eq!(normalize::new_all(&one_shot), expected, "{name}");
        // Not told its thread, the parser takes the first one it sees.
        assert_eq!(replay_06(None, bytes, &[bytes.len()]), one_shot, "{name}");
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed as u64);
        for size in 1..=8 {
            assert_eq!(
                replay_06(Some(THREAD), bytes, &[size]),
                one_shot,
                "{name}: {size}"
            );
        }
        for _ in 0..500 {
            let chunks = rng.chunks(97);
            let chunked = replay_06(Some(THREAD), bytes, &chunks);
            assert_eq!(chunked, one_shot, "{name}: chunks {chunks:?}");
        }
    }
}

// ---- the harness for mutated and generated streams ----

thread_local! {
    static FRAMED: RefCell<HashMap<Vec<u8>, Vec<Incoming>>> = RefCell::new(HashMap::new());
}

/// What 0.5's JSON-RPC reader (`h7_backend::rpc::Peer`, as the Codex
/// driver starts it) makes of `bytes` read to their end.
fn frame_05(bytes: &[u8]) -> Vec<Incoming> {
    let cacheable = bytes.len() <= 64 * 1024;
    if cacheable && let Some(hit) = FRAMED.with(|cache| cache.borrow().get(bytes).cloned()) {
        return hit;
    }
    let options = Options {
        omit_version: true,
        ..Options::default()
    };
    let (peer, incoming) = Peer::start(Cursor::new(bytes.to_vec()), sink(), options);
    let messages: Vec<Incoming> = incoming.iter().collect();
    drop(peer);
    if cacheable {
        FRAMED.with(|cache| {
            let mut cache = cache.borrow_mut();
            if cache.len() < 50_000 {
                cache.insert(bytes.to_vec(), messages.clone());
            }
        });
    }
    messages
}

/// 0.5: the reader, then `CodexDriver::incoming` with its thread known,
/// except that a `serverRequest/resolved` of another thread goes through
/// (entry `resolved-request-of-another-thread`).
struct Old05 {
    mapper: h7_codex::Mapper,
}

impl Old05 {
    fn bytes(&mut self, bytes: &[u8]) -> (Vec<h7_backend::Event>, Vec<Value>) {
        let mut events = Vec::new();
        let mut replies = Vec::new();
        for message in frame_05(bytes) {
            match message {
                Incoming::Notification { method, params } => {
                    if let Some(thread) = params["threadId"].as_str()
                        && thread != THREAD
                    {
                        if method != "serverRequest/resolved" {
                            continue;
                        }
                        normalize::allow("resolved-request-of-another-thread");
                    }
                    events.extend(self.mapper.notification(&method, &params));
                }
                Incoming::Request { id, method, params } => {
                    let event = self.mapper.request(&id, &method, &params);
                    if let h7_backend::Event::Notice { text, .. } = &event {
                        // `Peer::respond` / `Peer::respond_error`, Codex
                        // form (no `jsonrpc`).
                        replies.push(match method.as_str() {
                            COMMAND_APPROVAL | FILE_APPROVAL => {
                                json!({"id": id, "result": {"decision": "decline"}})
                            }
                            _ => json!({"id": id, "error": {"code": -32601, "message": text}}),
                        });
                    }
                    events.push(event);
                }
            }
        }
        (events, replies)
    }
}

struct New06 {
    parser: Lines<CodexParser>,
}

impl New06 {
    fn new(context: u64) -> New06 {
        New06 {
            parser: Lines::new(CodexParser::new(Some(THREAD.into()), context)),
        }
    }

    fn bytes(&mut self, bytes: &[u8], last: bool) -> (Vec<BackendEvent>, Vec<Value>) {
        let mut events = self.parser.feed(bytes);
        if last {
            events.extend(self.parser.finish());
        }
        let replies = (self.parser.take_replies().iter())
            .map(|reply| serde_json::from_str::<Value>(reply).expect("a reply is JSON"))
            .filter(|reply| {
                let listing = reply["method"] == "model/list";
                if listing {
                    normalize::allow("models-offered");
                }
                !listing
            })
            .collect();
        (events, replies)
    }

    fn answered(&mut self, key: &str) {
        self.parser.handler_mut().mapper_mut().answered(key);
    }
}

/// One line where 0.6 differs from 0.5 beyond the allowlist.
#[derive(Debug)]
#[allow(dead_code)] // Read through `Debug` in failure messages.
struct Diverged {
    at: usize,
    line: String,
    old: Vec<Value>,
    new: Vec<Value>,
    old_replies: Vec<Value>,
    new_replies: Vec<Value>,
}

#[derive(Debug, Default)]
struct Report {
    diverged: Vec<Diverged>,
    /// 0.6's whole stream.
    events: Vec<BackendEvent>,
    /// Lines 0.5 dropped silently and 0.6 reported as `BAD_LINE`.
    coded: usize,
}

fn excerpt(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(400)]).into_owned();
    if bytes.len() > 400 {
        format!("{text}... ({} bytes)", bytes.len())
    } else {
        text
    }
}

/// One line with a string `method` and `"id": null`, as 0.6 reads it: a
/// notification (entry `null-id-is-notification`).
fn null_id_as_notification(bytes: &[u8]) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(bytes);
    let mut value: Value = serde_json::from_str(text.trim_end_matches(['\n', '\r'])).ok()?;
    let fields = value.as_object_mut()?;
    if !(fields.get("id")?.is_null() && fields.get("method")?.is_string()) {
        return None;
    }
    fields.remove("id");
    let mut line = value.to_string().into_bytes();
    line.push(b'\n');
    Some(line)
}

/// Runs `ops` through both sides, comparing each line's events and
/// replies. Panics if 0.6's stream breaks the turn rule.
fn run(ops: &[Op], context: u64) -> Report {
    let mut old = Old05 {
        mapper: h7_codex::Mapper::with_context(context),
    };
    let mut new = New06::new(context);
    let mut report = Report::default();
    for (at, op) in ops.iter().enumerate() {
        let bytes = match op {
            Op::Answer(key) => {
                old.mapper.answered(key);
                new.answered(key);
                continue;
            }
            Op::Line(bytes) => bytes,
        };
        let as_notification = null_id_as_notification(bytes);
        if as_notification.is_some() {
            normalize::allow("null-id-is-notification");
        }
        let (old_events, old_replies) = old.bytes(as_notification.as_deref().unwrap_or(bytes));
        let (new_events, new_replies) = new.bytes(bytes, at + 1 == ops.len());
        let (old_canon, new_canon) = (
            normalize::old_all(&old_events),
            normalize::new_all(&new_events),
        );
        // Equal, modulo the entries the normalizer applied; else a coded
        // warning of an allowed class; else a finding.
        let equal = old_canon == new_canon && old_replies == new_replies;
        let coded = old_events.is_empty()
            && old_replies.is_empty()
            && new_replies.is_empty()
            && !new_events.is_empty()
            && new_events.iter().all(normalize::is_bad_line);
        if !equal && coded {
            normalize::allow("bad-line-where-05-was-silent");
            report.coded += 1;
        } else if !equal {
            report.diverged.push(Diverged {
                at,
                line: excerpt(bytes),
                old: old_canon,
                new: new_canon,
                old_replies,
                new_replies,
            });
        }
        report.events.extend(new_events);
    }
    if let Err(broken) = normalize::check_turns(&report.events) {
        panic!("turn rule: {broken}");
    }
    report
}

/// 0.6 alone on the same ops, each line's bytes cut by `chunks`.
fn rechunk(ops: &[Op], context: u64, chunks: &[usize]) -> Vec<BackendEvent> {
    let mut new = New06::new(context);
    let mut sizes = chunks.iter().cycle();
    let mut events = Vec::new();
    for op in ops {
        match op {
            Op::Answer(key) => new.answered(key),
            Op::Line(bytes) => {
                let mut rest = &bytes[..];
                while !rest.is_empty() {
                    let size = sizes.next().copied().unwrap_or(1);
                    let (piece, tail) = rest.split_at(size.clamp(1, rest.len()));
                    events.extend(new.parser.feed(piece));
                    rest = tail;
                }
            }
        }
    }
    if matches!(ops.last(), Some(Op::Line(_))) {
        events.extend(new.parser.finish());
    }
    events
}

#[test]
#[ignore = "nightly"]
fn the_05_reader_has_the_06_line_limit() {
    assert_eq!(Options::default().max_line, LineBuffer::DEFAULT_MAX);
}

#[test]
#[ignore = "nightly"]
fn every_entry_of_the_allowlist_cites_its_plan_line() {
    let mut ids = std::collections::BTreeSet::new();
    for entry in normalize::KNOWN_DIVERGENCES {
        assert!(ids.insert(entry.id), "{} twice", entry.id);
        assert!(
            entry.plan.starts_with("plan-6a:"),
            "{}: {}",
            entry.id,
            entry.plan
        );
        assert!(!entry.what.is_empty(), "{}", entry.id);
    }
}

#[test]
#[ignore = "nightly"]
fn the_fixtures_as_recorded_match_with_no_coded_warning() {
    for (name, bytes) in FIXTURES {
        let ops: Vec<Op> = lines_of(bytes)
            .iter()
            .map(|line| Op::Line(format!("{line}\n").into_bytes()))
            .collect();
        let report = run(&ops, 0);
        assert!(report.diverged.is_empty(), "{name}: {:#?}", report.diverged);
        assert_eq!(report.coded, 0, "{name}");
        // A resumed thread's context holds until Codex reports usage.
        let resumed = run(&ops, 5_000);
        assert!(
            resumed.diverged.is_empty(),
            "{name}: {:#?}",
            resumed.diverged
        );
    }
}

// ---- (d) every mutation of every fixture line ----

#[test]
#[ignore = "nightly"]
fn every_mutation_of_the_fixtures_matches_05_or_is_a_coded_warning() {
    let mut failures = Vec::new();
    let (mut cases, mut coded) = (0, 0);
    for (seed, (name, bytes)) in FIXTURES.iter().enumerate() {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03 ^ seed as u64);
        for case in mutate::cases(&lines_of(bytes)) {
            cases += 1;
            let ops: Vec<Op> = case.lines.iter().cloned().map(Op::Line).collect();
            let chunks = rng.chunks(64);
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                let report = run(&ops, 0);
                let chunked = rechunk(&ops, 0, &chunks);
                (report, chunked)
            }));
            match outcome {
                Err(panic) => {
                    let message = (panic.downcast_ref::<String>().cloned())
                        .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                        .unwrap_or_default();
                    failures.push(format!("{name}, {}: panicked: {message}", case.name));
                }
                Ok((report, chunked)) => {
                    coded += report.coded;
                    if chunked != report.events {
                        failures.push(format!(
                            "{name}, {}: chunks {chunks:?} change the events",
                            case.name
                        ));
                    }
                    for diverged in report.diverged {
                        failures.push(format!("{name}, {}: {diverged:#?}", case.name));
                    }
                }
            }
        }
    }
    eprintln!(
        "{cases} mutated streams, {coded} lines coded BAD_LINE where 0.5 was silent, allowlist uses {:?}",
        normalize::uses()
    );
    assert!(cases > 1_000, "{cases}");
    assert!(
        failures.is_empty(),
        "{} failures, first ones:\n{}",
        failures.len(),
        failures[..failures.len().min(25)].join("\n")
    );
}

#[test]
#[ignore = "nightly"]
fn lines_at_and_over_the_limit() {
    let max = LineBuffer::DEFAULT_MAX;
    let fixture: Vec<Vec<u8>> = lines_of(TURN)
        .iter()
        .map(|line| format!("{line}\n").into_bytes())
        .collect();
    let ended = |line: Vec<u8>, end: &[u8]| [line, end.to_vec()].concat();
    let variants: Vec<(&str, Vec<u8>, usize)> = vec![
        (
            "delta of the limit",
            ended(mutate::delta_of_len(max), b"\n"),
            0,
        ),
        (
            "delta of the limit, CRLF",
            ended(mutate::delta_of_len(max), b"\r\n"),
            0,
        ),
        (
            "delta one over",
            ended(mutate::delta_of_len(max + 1), b"\n"),
            1,
        ),
        (
            "delta one over, CRLF",
            ended(mutate::delta_of_len(max + 1), b"\r\n"),
            1,
        ),
        ("junk one over", ended(vec![b'x'; max + 1], b"\n"), 1),
        ("junk far over", ended(vec![b'{'; 2 * max + 3], b"\n"), 1),
    ];
    for at in [0, fixture.len() / 2, fixture.len()] {
        for (name, line, coded) in &variants {
            let mut lines = fixture.clone();
            lines.insert(at, line.clone());
            let ops: Vec<Op> = lines.into_iter().map(Op::Line).collect();
            let report = run(&ops, 0);
            assert!(
                report.diverged.is_empty(),
                "{name} at {at}: {:#?}",
                report.diverged
            );
            assert_eq!(report.coded, *coded, "{name} at {at}");
            assert_eq!(
                rechunk(&ops, 0, &[65_536, 4_093, 7]),
                report.events,
                "{name} at {at}"
            );
        }
    }
    // The last line, with no line end.
    for (len, coded) in [(max, 0), (max + 1, 1)] {
        let mut ops: Vec<Op> = fixture.iter().cloned().map(Op::Line).collect();
        ops.push(Op::Line(mutate::delta_of_len(len)));
        let report = run(&ops, 0);
        assert!(report.diverged.is_empty(), "{len}: {:#?}", report.diverged);
        assert_eq!(report.coded, coded, "{len}");
        assert_eq!(rechunk(&ops, 0, &[1 << 20, 3]), report.events, "{len}");
    }
}

#[test]
#[ignore = "nightly"]
fn one_line_per_message_kind_shows_each_class() {
    // Lines 0.5 read and 0.6 reads the same way, and lines of each class
    // of `bad-line-where-05-was-silent`.
    let cases: &[(&str, usize)] = &[
        (
            r#"{"id":1.5,"method":"item/tool/requestUserInput","params":{}}"#,
            1,
        ),
        (r#"{"id":true,"method":"x","params":{}}"#, 1),
        (r#"{"id":18446744073709551615,"method":"x","params":{}}"#, 1),
        (r#"{"method":5,"params":{}}"#, 1),
        (r#"{"id":3}"#, 1),
        (r#"[1,2]"#, 1),
        (r#"not json"#, 1),
        (r#"{"id":"s","result":{}}"#, 0),
        (r#"{"id":4,"error":{"code":1,"message":"no"}}"#, 0),
        (
            r#"{"id":null,"method":"item/agentMessage/delta","params":{"delta":"x"}}"#,
            0,
        ),
        (r#"{"id":9,"method":"attestation/generate","params":{}}"#, 0),
        (
            r#"{"id":"q","method":"item/commandExecution/requestApproval","params":{"kind":"writeStdin"}}"#,
            0,
        ),
    ];
    for (line, coded) in cases {
        let ops = vec![Op::Line(format!("{line}\n").into_bytes())];
        let report = run(&ops, 0);
        assert!(report.diverged.is_empty(), "{line}: {:#?}", report.diverged);
        assert_eq!(report.coded, *coded, "{line}");
    }
}

#[test]
#[ignore = "nightly"]
fn a_declined_request_gets_the_05_reply() {
    let ops = vec![Op::Line(
        br#"{"id":"q","method":"item/commandExecution/requestApproval","params":{"kind":"writeStdin"}}
"#
        .to_vec(),
    )];
    let report = run(&ops, 0);
    assert!(report.diverged.is_empty(), "{:#?}", report.diverged);
    assert!(matches!(
        &report.events[..],
        [BackendEvent {
            agent: None,
            body: EventBody::Notice { .. }
        }]
    ));
}

// ---- generated codex-shaped lines ----

/// Layer-1 proptest case count: `PROPTEST_CASES` when set, else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(32)))]
    #[test]
    #[ignore = "nightly"]
    fn generated_codex_lines_match_05(
        ops in mutate::ops(),
        context in prop_oneof![Just(0u64), any::<u64>()],
        chunks in prop::collection::vec(1usize..64, 1..8),
    ) {
        let report = run(&ops, context);
        prop_assert!(report.diverged.is_empty(), "{:#?}", report.diverged);
        prop_assert_eq!(rechunk(&ops, context, &chunks), report.events);
    }
}

// TEMP (CI check, removed before merge): the nightly's minimal input.
#[test]
fn temp_resolved_of_another_thread_matches() {
    let ops = vec![
        Op::Line(
            br#"{"id":7,"method":"item/tool/requestUserInput","params":{}}
"#
            .to_vec(),
        ),
        Op::Line(
            br#"{"method":"serverRequest/resolved","params":{"requestId":7,"threadId":"other"}}
"#
            .to_vec(),
        ),
    ];
    let report = run(&ops, 0);
    assert!(report.diverged.is_empty(), "{:#?}", report.diverged);
    assert!(normalize::uses().contains_key("resolved-request-of-another-thread"));
}
