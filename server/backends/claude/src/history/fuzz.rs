//! Strategies the randomized tests share: text built from the tags and
//! escapes the readers look for, and chat lines shaped like Claude Code's.

use proptest::prelude::*;
use serde_json::{Map, Value, json};

/// How many cases each property runs: `PROPTEST_CASES` when set (the
/// nightly job sets 20000), else `default`.
pub(crate) fn cases(default: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(default)
}

/// Pieces of text the readers treat specially, and a little of anything.
fn atom() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => ".{0,12}",
        1 => prop::sample::select(vec![
            "<command-name>", "</command-name>", "<command-message>", "</command-message>",
            "<command-args>", "</command-args>", "<local-command-stdout>",
            "</local-command-stdout>", "<system-reminder>", "</system-reminder>",
            "<task-notification>", "</task-notification>", "<status>", "</status>",
            "<task-id>", "</task-id>", "<tool-use-id>", "</tool-use-id>", "<summary>",
            "</summary>", "<h7-handoff>", "</h7-handoff>", "[Request interrupted by user]",
            "<context source=\"", "\">\n", "\n</context>\n\n", "&quot;", "&amp;", "&lt;",
            "\\ud800", "\\udc00", "\\\\", "\"", "\n", "\r\n", " ", "\u{feff}", "é", "\u{1F600}",
            "---", "\n---", "description:", "name:", " >-", " |", "\t",
        ])
        .prop_map(str::to_owned),
    ]
}

/// Text made of [`atom`]s.
pub(crate) fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(atom(), 0..10).prop_map(|parts| parts.concat())
}

/// Any JSON value with integer or simple float numbers, which serde reads
/// back exactly.
pub(crate) fn value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        any::<u64>().prop_map(|n| json!(n)),
        (-1000i32..1000).prop_map(|n| json!(f64::from(n) / 8.0)),
        text().prop_map(Value::String),
        any::<String>().prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 32, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            prop::collection::vec((key(), inner), 0..6)
                .prop_map(|pairs| Value::Object(pairs.into_iter().collect::<Map<_, _>>())),
        ]
    })
}

/// The keys Claude Code's lines use, and others.
fn key() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => prop::sample::select(vec![
            "type", "message", "content", "text", "uuid", "parentUuid", "logicalParentUuid",
            "isSidechain", "isMeta", "isCompactSummary", "subtype", "timestamp", "tool_use_id",
            "is_error", "attachment", "prompt", "usage", "input_tokens", "name", "id", "input",
            "cwd", "customTitle", "aiTitle", "summary", "model", "requestId",
            "compactMetadata", "postTokens",
        ])
        .prop_map(str::to_owned),
        1 => ".{0,6}",
    ]
}

/// One of `values` or, now and then, any value.
fn one_of(values: Vec<Value>) -> impl Strategy<Value = Value> {
    prop_oneof![4 => prop::sample::select(values), 1 => value()]
}

/// A content block as Claude Code writes them.
fn block() -> impl Strategy<Value = Value> {
    (
        one_of(vec![
            json!("text"),
            json!("tool_use"),
            json!("tool_result"),
            json!("image"),
            json!("thinking"),
        ]),
        prop_oneof![text().prop_map(Value::String), value()],
        one_of(vec![json!("t1"), json!("t2"), json!("")]),
        value(),
        one_of(vec![json!(true), json!(false)]),
    )
        .prop_map(|(kind, text, id, input, error)| {
            json!({"type": kind, "text": text, "id": id, "tool_use_id": id, "name": text,
                "input": input, "content": text, "is_error": error})
        })
}

/// A chat line shaped like Claude Code's, its fields now and then wrong.
pub(crate) fn line() -> impl Strategy<Value = Value> {
    (
        one_of(vec![
            json!("user"),
            json!("assistant"),
            json!("system"),
            json!("summary"),
            json!("queue-operation"),
            json!("attachment"),
            json!("custom-title"),
            json!("ai-title"),
        ]),
        prop_oneof![
            text().prop_map(Value::String),
            prop::collection::vec(block(), 0..4).prop_map(Value::Array),
            value(),
        ],
        (
            one_of(vec![json!(true), json!(false), Value::Null]),
            one_of(vec![json!(true), json!(false), Value::Null]),
            one_of(vec![json!("compact_boundary"), json!("other")]),
            one_of(vec![
                json!("2026-12-17T10:04:05.123Z"),
                json!("2026-02-30T00:00:00Z"),
                json!("not a time"),
            ]),
        ),
        one_of(vec![json!("a"), json!("b"), Value::Null]),
        text(),
    )
        .prop_map(|(kind, content, (side, meta, subtype, at), id, prompt)| {
            json!({
                "type": kind, "uuid": id, "parentUuid": id, "isSidechain": side,
                "isMeta": meta, "subtype": subtype, "timestamp": at, "cwd": prompt,
                "message": {"content": content, "usage": {"input_tokens": 1}, "model": "m"},
                "content": prompt, "summary": prompt, "customTitle": prompt, "aiTitle": prompt,
                "attachment": {"type": "queued_command", "prompt": prompt},
                "compactMetadata": {"postTokens": 7},
            })
        })
}
