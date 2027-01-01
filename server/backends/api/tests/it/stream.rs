#![allow(clippy::unwrap_used, clippy::expect_used)]

use anthropic::types::messages::MessageStreamEvent;
use h7_backend_api::AssistantBlock;
use h7_backend_api::stream::{StopReason, StreamError, StreamMapper, ToolUse, cost_usd};
use h7_backend_contract::{BackendManifest, EventBody, Usage};
use serde_json::{Value, json};

fn ev(value: Value) -> MessageStreamEvent {
    serde_json::from_value(value).unwrap()
}

fn feed(mapper: &mut StreamMapper, events: &[Value]) -> Vec<EventBody> {
    let mut out = Vec::new();
    for event in events {
        for e in mapper.event(&ev(event.clone())).unwrap() {
            assert!(e.agent.is_none());
            out.push(e.body);
        }
    }
    out
}

fn start() -> Value {
    json!({"type": "message_start", "message": {
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-6", "content": [],
        "stop_reason": null, "stop_sequence": null,
        "usage": {"input_tokens": 12, "output_tokens": 1, "cache_read_input_tokens": 100}}})
}

fn stop(reason: &str, output_tokens: u64) -> [Value; 2] {
    [
        json!({"type": "message_delta", "delta": {"stop_reason": reason, "stop_sequence": null}, "usage": {"output_tokens": output_tokens}}),
        json!({"type": "message_stop"}),
    ]
}

#[test]
fn text_streams_as_deltas_and_ends_as_one_block() {
    let mut m = StreamMapper::new();
    let mut events = vec![
        start(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Hel"}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "lo"}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(stop("end_turn", 7));
    let bodies = feed(&mut m, &events);
    assert_eq!(
        bodies,
        [
            EventBody::TextDelta { text: "Hel".into() },
            EventBody::TextDelta { text: "lo".into() },
            EventBody::Text {
                text: "Hello".into()
            },
        ]
    );
    let done = m.finish().unwrap();
    assert_eq!(done.stop, StopReason::EndTurn);
    assert_eq!(done.blocks, [AssistantBlock::Text("Hello".into())]);
    assert_eq!(
        (
            done.usage.input_tokens,
            done.usage.output_tokens,
            done.usage.cache_read_tokens
        ),
        (12, 7, 100)
    );
}

#[test]
fn thinking_keeps_its_signature_and_tool_input_is_parsed_at_the_end() {
    let mut m = StreamMapper::new();
    let mut events = vec![
        start(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Hmm."}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "read", "input": {}}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"path\": "}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "\"a.rs\"}"}}),
        json!({"type": "content_block_stop", "index": 1}),
    ];
    events.extend(stop("tool_use", 30));
    let bodies = feed(&mut m, &events);
    assert_eq!(
        bodies,
        [
            EventBody::ThinkingStarted,
            EventBody::ThinkingDelta {
                text: "Hmm.".into()
            },
            EventBody::Thinking {
                text: "Hmm.".into()
            },
            EventBody::ToolCall {
                id: "toolu_1".into(),
                name: "read".into(),
                input: json!({"path": "a.rs"})
            },
        ]
    );
    let done = m.finish().unwrap();
    assert_eq!(done.stop, StopReason::ToolUse);
    assert_eq!(
        done.blocks,
        [
            AssistantBlock::Thinking {
                thinking: "Hmm.".into(),
                signature: "sig".into()
            },
            AssistantBlock::ToolUse {
                id: "toolu_1".into(),
                name: "read".into(),
                input: json!({"path": "a.rs"})
            },
        ]
    );
    assert_eq!(
        done.tool_uses,
        [ToolUse {
            id: "toolu_1".into(),
            name: "read".into(),
            input: json!({"path": "a.rs"})
        }]
    );
}

#[test]
fn redacted_thinking_and_server_tool_blocks_are_kept_for_the_next_request() {
    let mut m = StreamMapper::new();
    let mut events = vec![
        start(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "redacted_thinking", "data": "EncRypted"}}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {}}}),
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"query\": \"rust\"}"}}),
        json!({"type": "content_block_stop", "index": 1}),
    ];
    events.extend(stop("pause_turn", 9));
    let bodies = feed(&mut m, &events);
    assert_eq!(
        bodies,
        [EventBody::ThinkingStarted],
        "server tools emit nothing H7 runs"
    );
    let done = m.finish().unwrap();
    assert_eq!(done.stop, StopReason::PauseTurn);
    assert_eq!(
        done.blocks[0],
        AssistantBlock::RedactedThinking {
            data: "EncRypted".into()
        }
    );
    match &done.blocks[1] {
        AssistantBlock::Raw(block) => {
            assert_eq!(block["type"], "server_tool_use");
            assert_eq!(block["input"], json!({"query": "rust"}));
        }
        other => panic!("{other:?}"),
    }
    assert!(
        done.tool_uses.is_empty(),
        "a server tool is not H7's to run"
    );
}

#[test]
fn a_tool_with_no_input_gets_an_empty_object() {
    let mut m = StreamMapper::new();
    let mut events = vec![
        start(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t", "name": "now", "input": {}}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(stop("tool_use", 1));
    feed(&mut m, &events);
    assert_eq!(m.finish().unwrap().tool_uses[0].input, json!({}));
}

#[test]
fn out_of_order_and_incomplete_streams_are_typed() {
    let mut m = StreamMapper::new();
    let early = ev(
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "x"}}),
    );
    let err = m.event(&early).unwrap_err();
    assert!(matches!(&err, StreamError::Order { event } if event == "content_block_delta"));
    assert_eq!(err.code(), h7_backend_contract::codes::TURN_FAILED);
    let mut m = StreamMapper::new();
    m.event(&ev(start())).unwrap();
    assert!(
        matches!(m.finish(), Err(StreamError::Incomplete(_))),
        "no message_stop"
    );
    let mut m = StreamMapper::new();
    let mut events = vec![
        start(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t", "name": "n", "input": {}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{bad"}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(stop("max_tokens", 1));
    let mut failed = None;
    for event in &events {
        if let Err(e) = m.event(&ev(event.clone())) {
            failed = Some(e);
            break;
        }
    }
    assert!(
        matches!(failed, Some(StreamError::ToolJson { ref id }) if id == "t"),
        "{failed:?}"
    );
}

#[test]
fn stop_reasons_parse() {
    let table = [
        ("end_turn", StopReason::EndTurn),
        ("tool_use", StopReason::ToolUse),
        ("max_tokens", StopReason::MaxTokens),
        ("stop_sequence", StopReason::StopSequence),
        ("pause_turn", StopReason::PauseTurn),
        ("refusal", StopReason::Refusal),
        ("something_new", StopReason::Other),
    ];
    for (text, want) in table {
        assert_eq!(StopReason::parse(text), want, "{text}");
    }
}

#[test]
fn cost_uses_the_models_prices_and_is_unknown_without_them() {
    let manifest = BackendManifest::parse(h7_backend_api::MANIFEST).unwrap();
    let opus = manifest.model("claude-opus-5-6").unwrap();
    let usage = Usage {
        input_tokens: 1_000_000,
        output_tokens: 100_000,
        cache_read_tokens: 1_000_000,
        cache_write_tokens: 0,
        raw: json!({}),
    };
    let cost = cost_usd(opus, &usage).unwrap();
    assert!((cost - (4.0 + 2.0 + 0.4)).abs() < 1e-9, "{cost}");
    let mut unpriced = opus.clone();
    unpriced.price_input_per_mtok = None;
    assert_eq!(cost_usd(&unpriced, &usage), None);
    // Cache writes cost more than input: with no cache-write price the cost is unknown, never guessed low.
    let mut no_write_price = opus.clone();
    no_write_price.price_cache_write_per_mtok = None;
    let writes = Usage {
        cache_write_tokens: 10,
        ..usage.clone()
    };
    assert_eq!(cost_usd(&no_write_price, &writes), None);
    assert!(
        cost_usd(&no_write_price, &usage).is_some(),
        "no cache writes, nothing to price"
    );
}
