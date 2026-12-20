//! Properties of the Claude CLI line parser: mutated fixture lines never
//! panic or blow up the output, control requests get well-formed replies,
//! the surrogate repair keeps valid JSON as it is, and every message's
//! output tokens are counted once.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_claude::{Event, Parser, json::lenient};
use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::test_runner::RngSeed;
use serde_json::{Value, json};

const TEXT: &str = include_str!("fixtures/text.jsonl");
const PARTIAL: &str = include_str!("fixtures/partial_thinking_tool.jsonl");
const SUBAGENTS: &str = include_str!("fixtures/subagents.jsonl");
const PARALLEL: &str = include_str!("fixtures/approval_parallel.jsonl");

fn fixture_lines() -> impl Iterator<Item = &'static str> {
    [
        TEXT,
        PARTIAL,
        SUBAGENTS,
        PARALLEL,
        include_str!("fixtures/approval_allow.jsonl"),
        include_str!("fixtures/approval_always.jsonl"),
        include_str!("fixtures/approval_deny.jsonl"),
        include_str!("fixtures/ask_user_question.jsonl"),
        include_str!("fixtures/compact.jsonl"),
        include_str!("fixtures/control_responses.jsonl"),
        include_str!("fixtures/resume.jsonl"),
        include_str!("fixtures/slash_command.jsonl"),
        include_str!("fixtures/subagents_background.jsonl"),
        include_str!("fixtures/tool.jsonl"),
    ]
    .into_iter()
    .flat_map(str::lines)
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

fn changed_field(line: &str, index: Index, remove: bool) -> String {
    let mut value = parse(line);
    let fields = value.as_object_mut().unwrap();
    let position = index.index(fields.len());
    let key = fields.keys().nth(position).unwrap().clone();
    if remove {
        fields.remove(&key);
    } else {
        let field = fields.get_mut(&key).unwrap();
        *field = if field.is_string() {
            json!(false)
        } else {
            json!("wrong type")
        };
    }
    value.to_string()
}

fn extreme_usage() -> impl Strategy<Value = String> {
    let mut targets = Vec::new();
    for line in fixture_lines() {
        let value = parse(line);
        for path in [
            "/message/usage/input_tokens",
            "/message/usage/cache_creation_input_tokens",
            "/message/usage/cache_read_input_tokens",
            "/message/usage/output_tokens",
            "/event/message/usage/output_tokens",
            "/event/usage/output_tokens",
            "/usage/output_tokens",
        ] {
            if value.pointer(path).is_some() {
                targets.push((line, path));
            }
        }
    }
    let count = select(vec![json!(u64::MAX), json!(1e30), json!(-1)]);
    (select(targets), count).prop_map(|((line, path), count)| {
        let mut value = parse(line);
        *value.pointer_mut(path).unwrap() = count;
        value.to_string()
    })
}

fn escaped_text() -> impl Strategy<Value = (String, String)> {
    let assistant = TEXT
        .lines()
        .find(|line| line.contains(r#""pong""#))
        .unwrap();
    let fragment = select(vec![
        (r"\ud800", "\u{fffd}"),
        (r"\uDFFF", "\u{fffd}"),
        (r"\ud83d\uDE00", "😀"),
        (r"\\ud800", r"\ud800"),
        (r#"\""#, "\""),
        ("é", "é"),
    ]);
    prop::collection::vec(fragment, 1..=6).prop_map(move |parts| {
        // Keep adjacent lone surrogates from forming a pair.
        let (raw, decoded): (Vec<_>, Vec<_>) = parts.into_iter().unzip();
        (
            assistant.replacen("pong", &raw.join(" "), 1),
            decoded.join(" "),
        )
    })
}

fn control_requests() -> impl Strategy<Value = Vec<String>> {
    let mut requests = PARALLEL
        .lines()
        .map(parse)
        .filter(|v| v["type"] == "control_request");
    let mut first = requests.next().unwrap();
    let second = requests.next().unwrap();
    // Both fixture requests are handled. Make one unsupported to force a reply.
    first["request"]["subtype"] = json!("elicitation");
    let subtype = select(vec![json!("can_use_tool"), json!("unknown"), Value::Null]);
    (subtype, prop::collection::vec(any::<char>(), 0..=12))
        .prop_map(move |(subtype, suffix)| {
            let mut other = second.clone();
            other["request"]["subtype"] = subtype;
            other["request_id"] = json!(format!("req-{}", suffix.into_iter().collect::<String>()));
            vec![first.to_string(), other.to_string()]
        })
        .prop_shuffle()
}

fn sequences() -> impl Strategy<Value = Vec<String>> {
    let lines = select(fixture_lines().collect::<Vec<_>>());
    let starts = fixture_lines()
        .filter(|line| parse(line)["event"]["type"] == "message_start")
        .collect::<Vec<_>>();
    let chunk = prop_oneof![
        2 => lines.clone().prop_map(|line| vec![line.to_owned()]),
        2 => (lines.clone(), any::<Index>(), any::<bool>())
            .prop_map(|(line, index, remove)| vec![changed_field(line, index, remove)]),
        2 => (lines, any::<Index>()).prop_map(|(line, index)| {
            // Parser::line takes &str even if the cut splits a character.
            let end = index.index(line.len() + 1);
            vec![String::from_utf8_lossy(&line.as_bytes()[..end]).into_owned()]
        }),
        1 => select(starts).prop_map(|line| vec![line.to_owned(); 2]),
        1 => control_requests(),
        1 => escaped_text().prop_map(|(line, _)| vec![line]),
        1 => extreme_usage().prop_map(|line| vec![line]),
    ];
    prop::collection::vec(chunk, 0..=8).prop_map(|chunks| chunks.into_iter().flatten().collect())
}

fn usage(event: &Event) -> Option<u64> {
    match event {
        Event::Usage { output_tokens } => Some(*output_tokens),
        Event::Nested { event, .. } => usage(event),
        _ => None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        rng_seed: RngSeed::Fixed(7),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn mutated_sequences_never_panic_or_exceed_output_limits(lines in sequences()) {
        let mut parser = Parser::new();
        let mut input_bytes = 0;
        let mut output_bytes = 0;
        for line in lines {
            input_bytes += line.len();
            let events = parser.line(&line);
            prop_assert!(events.len() <= 64);
            for event in events {
                output_bytes += serde_json::to_vec(&event).unwrap().len();
            }
        }
        prop_assert!(output_bytes <= 4 * input_bytes + 1024);
    }

    #[test]
    fn pending_replies_are_json_objects_with_matching_request_ids(lines in control_requests()) {
        let mut parser = Parser::new();
        let mut expected = Vec::new();
        for line in lines {
            let request = parse(&line);
            if request["request"]["subtype"] != "can_use_tool" {
                expected.push(request["request_id"].as_str().unwrap().to_owned());
            }
            parser.line(&line);
        }
        let replies = parser.take_replies();
        prop_assert!(!replies.is_empty());
        prop_assert_eq!(replies.len(), expected.len());
        for (line, id) in replies.into_iter().zip(expected) {
            let reply = parse(&line);
            prop_assert!(reply.is_object());
            prop_assert_eq!(reply["response"]["request_id"].as_str(), Some(id.as_str()));
        }
        prop_assert!(parser.take_replies().is_empty());
    }

    #[test]
    fn lenient_json_preserves_valid_values_and_is_idempotent(
        fixture in select(fixture_lines().collect::<Vec<_>>()),
        (escaped, expected) in escaped_text(),
    ) {
        for line in [fixture, escaped.as_str()] {
            let repaired = lenient(line);
            prop_assert!(std::str::from_utf8(repaired.as_bytes()).is_ok());
            let twice = lenient(&repaired);
            prop_assert_eq!(&*twice, &*repaired);
            if let Ok(original) = serde_json::from_str::<Value>(line) {
                prop_assert_eq!(parse(&repaired), original);
            }
        }
        let repaired = parse(&lenient(&escaped));
        let text = repaired["message"]["content"][0]["text"].as_str();
        prop_assert_eq!(text, Some(expected.as_str()));
        // The parser's own repair helper is private. Check its text event too.
        prop_assert_eq!(Parser::new().line(&escaped), vec![Event::Text { text: expected }]);
    }

    #[test]
    fn each_message_delta_counts_once(
        messages in prop::collection::vec(0u64..10_000, 1..=8),
        nested in any::<bool>(),
    ) {
        let fixture = if nested { SUBAGENTS } else { PARTIAL };
        let mut lines = fixture.lines().map(parse);
        let mut start = lines.find(|v| v["event"]["type"] == "message_start").unwrap();
        let mut snapshot = lines.find(|v| v["type"] == "assistant").unwrap();
        let mut delta = lines.find(|v| v["event"]["type"] == "message_delta").unwrap();

        // TurnEnded copies the CLI's totals. Count the parser's Usage events.
        let mut parser = Parser::new();
        let mut reported = Vec::new();
        let mut feed = |line: &str| reported.extend(parser.line(line).iter().filter_map(usage));
        let mut expected = Vec::new();
        for (i, tokens) in messages.into_iter().enumerate() {
            let id = format!("msg_{i}");
            start["uuid"] = json!(format!("start-{i}"));
            start["api_message_id"] = json!(id);
            start["event"]["message"]["id"] = json!(id);
            snapshot["uuid"] = json!(format!("snapshot-{i}"));
            snapshot["message"]["id"] = json!(id);
            delta["uuid"] = json!(format!("delta-{i}"));
            delta["api_message_id"] = json!(id);
            delta["event"]["usage"]["output_tokens"] = json!(tokens);
            expected.push(tokens);

            feed(&start.to_string());
            feed(&snapshot.to_string());
            feed(&delta.to_string());
        }
        prop_assert_eq!(reported.iter().sum::<u64>(), expected.iter().sum::<u64>());
        prop_assert_eq!(reported, expected);
    }
}
