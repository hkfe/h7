//! Tests that pin behaviour mutation testing (cargo-mutants) found
//! unchecked: each one kills mutants that survived the other tests.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::borrow::Cow;

use h7_backend_contract::lenient::lenient;
use h7_backend_contract::rpc::{RpcId, RpcResponse};
use h7_backend_contract::*;
use serde_json::{Value, json};

// lenient ---------------------------------------------------------------

fn parsed(line: &str) -> String {
    let value: Value = serde_json::from_str(&lenient(line)).unwrap();
    value["t"].as_str().unwrap().to_owned()
}

#[test]
fn an_escaped_surrogate_pair_is_left_alone() {
    let line = r#"{"t":"\ud83d\ude00 \uD83D\uDE00"}"#;
    assert!(matches!(lenient(line), Cow::Borrowed(_)));
    assert_eq!(parsed(line), "\u{1f600} \u{1f600}");
}

#[test]
fn a_high_surrogate_without_its_low_half_is_lone() {
    // Followed by another escape that is not a low surrogate.
    assert_eq!(lenient(r"\ud83d\u0041"), r"\ufffd\u0041");
    assert_eq!(parsed(r#"{"t":"\ud83d\u0041"}"#), "\u{fffd}A");
    // Followed by a short escape: `\n` is no `\u`.
    assert_eq!(lenient(r"\ud83d\n"), r"\ufffd\n");
    assert_eq!(parsed(r#"{"t":"\ud83d\n"}"#), "\u{fffd}\n");
    // A low half's digits with no backslash before them.
    assert_eq!(lenient(r"\ud83dXude00"), r"\ufffdXude00");
    // An escaped backslash, then a low half's text: not an escape.
    assert_eq!(lenient(r"\ud83d\\ude00"), r"\ufffd\\ude00");
    assert_eq!(parsed(r#"{"t":"\ud83d\\ude00"}"#), "\u{fffd}\\ude00");
    // A high surrogate followed by another high surrogate's pair.
    assert_eq!(lenient(r"\ud83d\ud83d\ude00"), r"\ufffd\ud83d\ude00");
    // Cut short: the low half's escape has fewer than four digits.
    assert_eq!(lenient(r"\ud83d\ude0"), r"\ufffd\ude0");
}

#[test]
fn a_lone_low_surrogate_is_replaced_wherever_it_is() {
    assert_eq!(lenient(r"\ude00"), r"\ufffd");
    assert_eq!(lenient(r"\uDFFFz"), r"\ufffdz");
    assert_eq!(lenient(r"a\udc00"), r"a\ufffd");
}

#[test]
fn surrogates_after_a_pair_are_still_seen() {
    assert_eq!(
        lenient(r"\ud83d\ude00\ud83d"),
        r"\ud83d\ude00\ufffd"
    );
    assert_eq!(
        parsed(r#"{"t":"\ud83d\ude00\ud83d"}"#),
        "\u{1f600}\u{fffd}"
    );
}

#[test]
fn escapes_at_the_start_and_bad_escapes_are_stepped_over() {
    // A short escape at index 0, then a lone surrogate.
    assert_eq!(lenient(r"\n\ud83d"), r"\n\ufffd");
    // A `\u` with no four hex digits, at index 0 and later.
    assert_eq!(lenient(r"\uZZZZ\ud83d"), r"\uZZZZ\ufffd");
    assert_eq!(lenient(r"ab\u12\ud83d"), r"ab\u12\ufffd");
    // Two lone surrogates in a row, from index 0.
    assert_eq!(lenient(r"\ud83d\ud83d"), r"\ufffd\ufffd");
    assert_eq!(lenient(r"\udead\ud83dx"), r"\ufffd\ufffdx");
    // A trailing backslash or `\u` ends the line safely.
    assert_eq!(lenient(r"\ud83d\"), r"\ufffd\");
    assert_eq!(lenient(r"\ud83d\u"), r"\ufffd\u");
}

#[test]
fn a_line_without_surrogate_escapes_is_borrowed() {
    assert!(matches!(lenient(r#"{"t":"\u0041\n"}"#), Cow::Borrowed(_)));
    // Mentions `\ud` but holds nothing to replace: still borrowed.
    assert!(matches!(lenient(r"\\ud83d"), Cow::Borrowed(_)));
    assert!(matches!(lenient(r"\udZZZ"), Cow::Borrowed(_)));
}

// lines -----------------------------------------------------------------

#[test]
fn the_default_line_limit_is_sixteen_mebibytes() {
    assert_eq!(LineBuffer::DEFAULT_MAX, 16_777_216);
}

#[test]
fn a_line_exactly_at_the_limit_is_kept() {
    let mut buffer = LineBuffer::new(3);
    assert_eq!(
        buffer.push(b"abc\nabc\r\nabcd\n"),
        [
            Line::Text("abc".into()),
            Line::Text("abc".into()),
            Line::TooLong { len: 4 },
        ]
    );
    assert_eq!(buffer.push(b"abc"), Vec::<Line>::new());
    assert_eq!(buffer.finish(), Some(Line::Text("abc".into())));
    assert_eq!(buffer.finish(), None);
}

#[test]
fn a_limit_of_zero_keeps_only_empty_lines() {
    let mut buffer = LineBuffer::new(0);
    assert_eq!(
        buffer.push(b"\n\r\nx\n"),
        [
            Line::Text(String::new()),
            Line::Text(String::new()),
            Line::TooLong { len: 1 },
        ]
    );
}

#[test]
fn a_dropped_last_line_is_reported_at_finish() {
    let mut buffer = LineBuffer::new(2);
    assert_eq!(buffer.push(b"ok\nabcdef"), [Line::Text("ok".into())]);
    assert_eq!(buffer.finish(), Some(Line::TooLong { len: 6 }));
    assert_eq!(buffer.finish(), None);
}

// parser ----------------------------------------------------------------

/// A handler that keeps every default of [`LineHandler`].
struct Plain;

impl LineHandler for Plain {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        vec![BackendEvent::main(EventBody::Text { text: line.into() })]
    }
}

/// A stream parser that keeps every default of [`StreamParser`].
struct Bare;

impl StreamParser for Bare {
    fn feed(&mut self, _bytes: &[u8]) -> Vec<BackendEvent> {
        Vec::new()
    }

    fn finish(&mut self) -> Vec<BackendEvent> {
        Vec::new()
    }
}

#[test]
fn the_trait_defaults_hand_over_nothing() {
    let mut bare = Bare;
    assert!(bare.take_replies().is_empty());
    assert!(bare.take_responses().is_empty());

    let mut plain = Plain;
    assert!(plain.end().is_empty());
    assert!(LineHandler::take_replies(&mut plain).is_empty());
    assert!(LineHandler::take_responses(&mut plain).is_empty());

    let mut stream = Lines::new(Plain);
    let events = replay(&mut stream, b"a\n", 1);
    // The default end adds nothing after the last line.
    assert_eq!(
        bodies(events),
        [
            EventBody::TurnStarted,
            EventBody::Text { text: "a".into() }
        ]
    );
    assert!(stream.take_replies().is_empty());
    assert!(stream.take_responses().is_empty());
}

/// A handler with a JSON-RPC response waiting.
struct Answering(Vec<RpcResponse>);

impl LineHandler for Answering {
    fn line(&mut self, _line: &str) -> Vec<BackendEvent> {
        Vec::new()
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        std::mem::take(&mut self.0)
    }
}

#[test]
fn lines_hands_over_the_handlers_responses() {
    let response = RpcResponse {
        id: RpcId::Num(7),
        result: Ok(json!({"ok": true})),
    };
    let mut stream = Lines::new(Answering(vec![response.clone()]));
    assert_eq!(stream.take_responses(), [response]);
    assert!(stream.take_responses().is_empty());
    assert!(stream.handler().0.is_empty());
    stream.handler_mut().0.push(RpcResponse {
        id: RpcId::Str("x".into()),
        result: Ok(Value::Null),
    });
    assert_eq!(stream.take_responses().len(), 1);
}

#[test]
fn replay_with_a_zero_chunk_still_feeds_everything() {
    let mut stream = Lines::new(Plain);
    let events = replay(&mut stream, b"a\nb", 0);
    assert_eq!(
        bodies(events),
        [
            EventBody::TurnStarted,
            EventBody::Text { text: "a".into() },
            EventBody::Text { text: "b".into() }
        ]
    );
}

#[test]
fn a_turn_gate_reports_whether_a_turn_is_open() {
    let mut gate = TurnGate::default();
    assert!(!gate.is_open());
    gate.pass(vec![BackendEvent::main(EventBody::Text { text: "x".into() })]);
    assert!(gate.is_open());
    // A subagent's turn end does not close the main turn.
    let end = EventBody::TurnEnded {
        status: TurnStatus::Completed,
        usage: Usage::default(),
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms: 0,
    };
    gate.pass(vec![BackendEvent::sub(AgentId::new("a"), end.clone())]);
    assert!(gate.is_open());
    gate.pass(vec![BackendEvent::main(end)]);
    assert!(!gate.is_open());
}

// agents ----------------------------------------------------------------

#[test]
fn is_open_tracks_an_agent_from_start_to_end() {
    let mut tree = AgentTree::new();
    let a = AgentId::new("a");
    assert!(!tree.is_open(&a));
    tree.spawn(SpawnRequest {
        id: a.clone(),
        parent: None,
        kind: SubagentKind::Task,
        description: "d".into(),
        subagent_type: None,
        background: false,
        ends_with_turn: false,
    });
    assert!(tree.is_open(&a));
    assert!(!tree.is_open(&AgentId::new("b")));
    tree.call_result(&a, "done", false);
    assert!(!tree.is_open(&a));
    assert_eq!(tree.open_count(), 0);
}
