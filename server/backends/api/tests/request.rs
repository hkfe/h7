#![allow(clippy::unwrap_used, clippy::expect_used)]

use anthropic::transport::mock::MockHttpClient;
use anthropic::types::messages::Message;
use h7_backend_api::*;
use serde_json::{Value, json};
use std::time::Duration;

/// The JSON body the SDK sends for `turn` (through its mock client: no
/// network). The call sets a timeout: without one the SDK refuses a
/// non-streaming request whose `max_tokens` is above 21,333. Plan 6B
/// streams, so the real send path never hits that check.
async fn sent(turn: &ApiTurn) -> Value {
    let api = MockHttpClient::new();
    api.push_message(Message::mock("ok"));
    let params = build(turn).unwrap();
    api.client()
        .messages()
        .create(params)
        .timeout(Duration::from_secs(600))
        .await
        .unwrap();
    api.last_request().json()
}

fn turn(messages: Vec<ApiMessage>) -> ApiTurn {
    ApiTurn {
        model: "claude-opus-5-6".into(),
        system: Some("Be brief.".into()),
        messages,
        tools: vec![],
        max_tokens: 64_000,
        effort: Effort::Medium,
    }
}

#[tokio::test]
async fn a_plain_turn_sets_model_effort_and_adaptive_thinking() {
    let body = sent(&turn(vec![ApiMessage::User(vec![UserBlock::Text(
        "hi".into(),
    )])]))
    .await;
    assert_eq!(body["model"], "claude-opus-5-6");
    assert_eq!(body["max_tokens"], 64_000);
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["thinking"]["display"], "summarized");
    assert_eq!(body["output_config"]["effort"], "medium");
    let system = body["system"].to_string();
    assert!(system.contains("Be brief."), "{system}");
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"][0]["type"], "text");
    assert_eq!(body["messages"][0]["content"][0]["text"], "hi");
}

#[tokio::test]
async fn history_replays_thinking_tool_calls_and_results_in_order() {
    let body = sent(&turn(vec![
        ApiMessage::User(vec![UserBlock::Text("list files".into())]),
        ApiMessage::Assistant(vec![
            AssistantBlock::Thinking {
                thinking: "".into(),
                signature: "sig".into(),
            },
            AssistantBlock::Text("Looking.".into()),
            AssistantBlock::ToolUse {
                id: "toolu_1".into(),
                name: "Bash".into(),
                input: json!({"command": "ls"}),
            },
        ]),
        // The text comes first here; results must lead the message.
        ApiMessage::User(vec![
            UserBlock::Text("and be quick".into()),
            UserBlock::ToolResult {
                tool_use_id: "toolu_1".into(),
                content: "a\nb".into(),
                is_error: false,
            },
        ]),
    ]))
    .await;
    let assistant = &body["messages"][1];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["content"][0]["type"], "thinking");
    assert_eq!(assistant["content"][0]["signature"], "sig");
    assert_eq!(assistant["content"][1]["text"], "Looking.");
    assert_eq!(assistant["content"][2]["type"], "tool_use");
    assert_eq!(assistant["content"][2]["id"], "toolu_1");
    assert_eq!(assistant["content"][2]["input"], json!({"command": "ls"}));
    let user = &body["messages"][2];
    assert_eq!(user["content"][0]["type"], "tool_result");
    assert_eq!(user["content"][0]["tool_use_id"], "toolu_1");
    assert_eq!(user["content"][1]["text"], "and be quick");
}

#[tokio::test]
async fn tools_are_declared_with_their_schema_and_stream_their_input() {
    let mut t = turn(vec![ApiMessage::User(vec![UserBlock::Text("hi".into())])]);
    t.tools.push(ApiTool {
        name: "read_file".into(),
        description: "Read a file in the workspace".into(),
        input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
    });
    let body = sent(&t).await;
    let tool = &body["tools"][0];
    assert_eq!(tool["name"], "read_file");
    assert_eq!(tool["description"], "Read a file in the workspace");
    assert_eq!(tool["input_schema"]["required"], json!(["path"]));
    assert_eq!(tool["eager_input_streaming"], true);
}

#[tokio::test]
async fn images_go_as_base64_blocks() {
    let body = sent(&turn(vec![ApiMessage::User(vec![
        UserBlock::Image {
            media_type: "image/png".into(),
            data: "iVBORw0K".into(),
        },
        UserBlock::Text("what is this?".into()),
    ])]))
    .await;
    let image = &body["messages"][0]["content"][0];
    assert_eq!(image["type"], "image");
    assert_eq!(image["source"]["type"], "base64");
    assert_eq!(image["source"]["media_type"], "image/png");
    assert_eq!(image["source"]["data"], "iVBORw0K");
}

#[test]
fn bad_turns_are_refused_with_a_code() {
    let user = || ApiMessage::User(vec![UserBlock::Text("hi".into())]);
    assert!(matches!(
        build(&turn(vec![])).unwrap_err(),
        BuildError::NoMessages
    ));
    assert!(matches!(
        build(&turn(vec![ApiMessage::Assistant(vec![
            AssistantBlock::Text("x".into())
        ])]))
        .unwrap_err(),
        BuildError::FirstNotUser
    ));
    let mut zero = turn(vec![user()]);
    zero.max_tokens = 0;
    assert!(matches!(build(&zero).unwrap_err(), BuildError::MaxTokens));
    let bmp = turn(vec![ApiMessage::User(vec![UserBlock::Image {
        media_type: "image/bmp".into(),
        data: "x".into(),
    }])]);
    assert!(matches!(build(&bmp).unwrap_err(), BuildError::ImageType(t) if t == "image/bmp"));
    let mut bad_tool = turn(vec![user()]);
    bad_tool.tools.push(ApiTool {
        name: "t".into(),
        description: String::new(),
        input_schema: json!("not a schema"),
    });
    let error = build(&bad_tool).unwrap_err();
    assert!(matches!(&error, BuildError::ToolSchema { name, .. } if name == "t"));
    // The SDK's reason is kept as the source, not flattened into text.
    assert!(std::error::Error::source(&error).is_some());
    assert_eq!(BuildError::NoMessages.code(), "h7/backend_api_request");
}

#[test]
fn effort_names_parse() {
    assert_eq!(Effort::parse("xhigh"), Some(Effort::XHigh));
    assert_eq!(Effort::parse("medium"), Some(Effort::Medium));
    assert_eq!(Effort::parse("turbo"), None);
}
