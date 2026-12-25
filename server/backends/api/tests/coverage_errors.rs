//! Coverage of h7-backend-api's refusals: every `BuildError` variant
//! reached by building a real turn, its code (`h7/backend_api_request`)
//! and message, plus the request parts the other tests leave out (every
//! effort, every image type, no system prompt, a bad block in a later
//! message).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use anthropic::transport::mock::MockHttpClient;
use anthropic::types::messages::Message;
use h7_backend_api::*;
use serde_json::{Value, json};

fn hi() -> ApiMessage {
    ApiMessage::User(vec![UserBlock::Text("hi".into())])
}

fn turn(messages: Vec<ApiMessage>) -> ApiTurn {
    ApiTurn {
        model: "claude-opus-5-6".into(),
        system: None,
        messages,
        tools: vec![],
        max_tokens: 1_024,
        effort: Effort::High,
    }
}

/// The JSON the SDK sends for `turn`, through its mock client.
async fn sent(turn: &ApiTurn) -> Value {
    let api = MockHttpClient::new();
    api.push_message(Message::mock("ok"));
    api.client()
        .messages()
        .create(build(turn).unwrap())
        .timeout(Duration::from_secs(600))
        .await
        .unwrap();
    api.last_request().json()
}

/// Every way `build` refuses a turn, each reached through `build`.
fn refused() -> Vec<(&'static str, ApiTurn)> {
    let mut zero = turn(vec![hi()]);
    zero.max_tokens = 0;
    let mut bad_tool = turn(vec![hi()]);
    bad_tool.tools.push(ApiTool {
        name: "grep".into(),
        description: "search".into(),
        input_schema: json!(["not", "an", "object"]),
    });
    vec![
        ("no messages", turn(vec![])),
        (
            "assistant first",
            turn(vec![ApiMessage::Assistant(vec![AssistantBlock::Text(
                "x".into(),
            )])]),
        ),
        ("zero max_tokens", zero),
        (
            "empty message",
            turn(vec![
                hi(),
                ApiMessage::Assistant(vec![AssistantBlock::Text("ok".into())]),
                ApiMessage::User(vec![]),
            ]),
        ),
        (
            "bad image",
            turn(vec![ApiMessage::User(vec![UserBlock::Image {
                media_type: "image/tiff".into(),
                data: "AAAA".into(),
            }])]),
        ),
        ("bad tool schema", bad_tool),
    ]
}

#[test]
fn every_refusal_has_the_request_code_and_its_message() {
    let want = [
        ("no messages", "the turn has no messages"),
        (
            "assistant first",
            "the first message of a turn must be the user's",
        ),
        ("zero max_tokens", "max_tokens must be above zero"),
        (
            "empty message",
            "message 2 is empty or has an empty text block",
        ),
        (
            "bad image",
            "image type image/tiff is not one the API takes (png, jpeg, gif, webp)",
        ),
        ("bad tool schema", "tool grep has a bad input schema"),
    ];
    let cases = refused();
    assert_eq!(cases.len(), want.len());
    for ((name, t), (want_name, message)) in cases.iter().zip(want) {
        assert_eq!(*name, want_name);
        let e = build(t).unwrap_err();
        assert_eq!(e.code(), "h7/backend_api_request", "{name}");
        assert_eq!(e.to_string(), message, "{name}");
        // Only the schema error has a cause, and it is not in the message.
        let source = std::error::Error::source(&e);
        assert_eq!(source.is_some(), *name == "bad tool schema", "{name}");
        if let Some(source) = source {
            assert!(!e.to_string().contains(&source.to_string()));
        }
    }
}

#[test]
fn refusals_are_checked_in_order() {
    // max_tokens comes first, then empty messages, then the first's role.
    let mut both = turn(vec![]);
    both.max_tokens = 0;
    assert!(matches!(build(&both).unwrap_err(), BuildError::MaxTokens));
    let empty_assistant_first = turn(vec![ApiMessage::Assistant(vec![])]);
    assert!(matches!(
        build(&empty_assistant_first).unwrap_err(),
        BuildError::EmptyMessage(0)
    ));
    // An empty text anywhere in the history names its message.
    let later = turn(vec![
        hi(),
        ApiMessage::Assistant(vec![
            AssistantBlock::Text("a".into()),
            AssistantBlock::Text(String::new()),
        ]),
    ]);
    assert!(matches!(
        build(&later).unwrap_err(),
        BuildError::EmptyMessage(1)
    ));
}

#[test]
fn a_bad_image_in_a_later_message_is_refused_too() {
    let t = turn(vec![
        hi(),
        ApiMessage::Assistant(vec![AssistantBlock::Text("send it".into())]),
        ApiMessage::User(vec![
            UserBlock::Text("here".into()),
            UserBlock::Image {
                media_type: "image/svg+xml".into(),
                data: "PHN2Zz4=".into(),
            },
        ]),
    ]);
    let e = build(&t).unwrap_err();
    assert!(matches!(&e, BuildError::ImageType(m) if m == "image/svg+xml"));
    // Media types are matched exactly.
    let upper = turn(vec![ApiMessage::User(vec![UserBlock::Image {
        media_type: "IMAGE/PNG".into(),
        data: "x".into(),
    }])]);
    assert!(matches!(
        build(&upper).unwrap_err(),
        BuildError::ImageType(_)
    ));
}

#[test]
fn a_second_bad_tool_is_named() {
    let mut t = turn(vec![hi()]);
    t.tools.push(ApiTool {
        name: "good".into(),
        description: String::new(),
        input_schema: json!({"type": "object"}),
    });
    t.tools.push(ApiTool {
        name: "bad".into(),
        description: String::new(),
        input_schema: json!(null),
    });
    let e = build(&t).unwrap_err();
    assert!(matches!(&e, BuildError::ToolSchema { name, .. } if name == "bad"));
}

#[tokio::test]
async fn every_effort_is_sent_by_its_name() {
    for (effort, name) in [
        (Effort::Low, "low"),
        (Effort::Medium, "medium"),
        (Effort::High, "high"),
        (Effort::XHigh, "xhigh"),
        (Effort::Max, "max"),
    ] {
        assert_eq!(Effort::parse(name), Some(effort));
        let mut t = turn(vec![hi()]);
        t.effort = effort;
        let body = sent(&t).await;
        assert_eq!(body["output_config"]["effort"], name);
    }
    for other in ["", "Low", "HIGH", "x-high", "minimal"] {
        assert_eq!(Effort::parse(other), None, "{other}");
    }
}

#[tokio::test]
async fn every_image_type_is_sent_and_no_system_means_none() {
    for media in ["image/png", "image/jpeg", "image/gif", "image/webp"] {
        let body = sent(&turn(vec![ApiMessage::User(vec![UserBlock::Image {
            media_type: media.into(),
            data: "AAAA".into(),
        }])]))
        .await;
        assert_eq!(
            body["messages"][0]["content"][0]["source"]["media_type"],
            media
        );
        assert!(body.get("system").is_none(), "{body}");
    }
}

#[tokio::test]
async fn tool_results_lead_even_when_several_come_last() {
    let body = sent(&turn(vec![
        hi(),
        ApiMessage::Assistant(vec![
            AssistantBlock::ToolUse {
                id: "a".into(),
                name: "Bash".into(),
                input: json!({}),
            },
            AssistantBlock::ToolUse {
                id: "b".into(),
                name: "Bash".into(),
                input: json!({}),
            },
        ]),
        ApiMessage::User(vec![
            UserBlock::Text("first".into()),
            UserBlock::ToolResult {
                tool_use_id: "a".into(),
                content: "1".into(),
                is_error: false,
            },
            UserBlock::Text("second".into()),
            UserBlock::ToolResult {
                tool_use_id: "b".into(),
                content: "2".into(),
                is_error: true,
            },
        ]),
    ]))
    .await;
    let content = &body["messages"][2]["content"];
    let kinds: Vec<&str> = content
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["tool_result", "tool_result", "text", "text"]);
    // Each side keeps its own order.
    assert_eq!(content[0]["tool_use_id"], "a");
    assert_eq!(content[1]["tool_use_id"], "b");
    assert_eq!(content[2]["text"], "first");
    assert_eq!(content[3]["text"], "second");
}
