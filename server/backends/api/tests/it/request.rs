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
    assert_eq!(body["system"], "Be brief.");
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
                thinking: "The user wants a listing.".into(),
                signature: "sig".into(),
            },
            AssistantBlock::RedactedThinking {
                data: "EmwKAhgBEgy3va".into(),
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
    assert_eq!(
        assistant["content"][0]["thinking"],
        "The user wants a listing."
    );
    assert_eq!(assistant["content"][0]["signature"], "sig");
    assert_eq!(
        assistant["content"][1],
        json!({"type": "redacted_thinking", "data": "EmwKAhgBEgy3va"})
    );
    assert_eq!(assistant["content"][2]["text"], "Looking.");
    assert_eq!(assistant["content"][3]["type"], "tool_use");
    assert_eq!(assistant["content"][3]["id"], "toolu_1");
    assert_eq!(assistant["content"][3]["input"], json!({"command": "ls"}));
    let user = &body["messages"][2];
    assert_eq!(user["content"][0]["type"], "tool_result");
    assert_eq!(user["content"][0]["tool_use_id"], "toolu_1");
    assert_eq!(user["content"][0]["content"], "a\nb");
    assert_eq!(user["content"][0]["is_error"], false);
    assert_eq!(user["content"][1]["text"], "and be quick");
}

#[tokio::test]
async fn a_failed_tool_result_is_sent_as_an_error() {
    let body = sent(&turn(vec![
        ApiMessage::User(vec![UserBlock::Text("run it".into())]),
        ApiMessage::Assistant(vec![AssistantBlock::ToolUse {
            id: "toolu_1".into(),
            name: "Bash".into(),
            input: json!({"command": "false"}),
        }]),
        ApiMessage::User(vec![UserBlock::ToolResult {
            tool_use_id: "toolu_1".into(),
            content: "exit 1".into(),
            is_error: true,
        }]),
    ]))
    .await;
    let result = &body["messages"][2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["is_error"], true);
    assert_eq!(result["content"], "exit 1");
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
    let image = |media_type: &str| UserBlock::Image {
        media_type: media_type.into(),
        data: "x".into(),
    };
    let tool = |name: &str, input_schema: Value| ApiTool {
        name: name.into(),
        description: String::new(),
        input_schema,
    };
    let mut zero = turn(vec![user()]);
    zero.max_tokens = 0;
    let mut bad_tool = turn(vec![user()]);
    bad_tool.tools.push(tool("t", json!("not a schema")));
    let mut second_bad_tool = turn(vec![user()]);
    second_bad_tool.tools.extend([
        tool("good", json!({"type": "object"})),
        tool("bad", json!(null)),
    ]);
    let cases = [
        (turn(vec![]), "the turn has no messages"),
        (
            turn(vec![ApiMessage::Assistant(vec![AssistantBlock::Text(
                "x".into(),
            )])]),
            "the first message of a turn must be the user's",
        ),
        (zero, "max_tokens must be above zero"),
        (
            turn(vec![
                user(),
                ApiMessage::Assistant(vec![AssistantBlock::Text("ok".into())]),
                ApiMessage::User(vec![]),
            ]),
            "message 2 is empty or has an empty text block",
        ),
        (
            turn(vec![ApiMessage::User(vec![image("image/bmp")])]),
            "image type image/bmp is not one the API takes (png, jpeg, gif, webp)",
        ),
        // In a later message too.
        (
            turn(vec![
                user(),
                ApiMessage::Assistant(vec![AssistantBlock::Text("send it".into())]),
                ApiMessage::User(vec![UserBlock::Text("here".into()), image("image/svg+xml")]),
            ]),
            "image type image/svg+xml is not one the API takes (png, jpeg, gif, webp)",
        ),
        // Media types match exactly.
        (
            turn(vec![ApiMessage::User(vec![image("IMAGE/PNG")])]),
            "image type IMAGE/PNG is not one the API takes (png, jpeg, gif, webp)",
        ),
        (bad_tool, "tool t has a bad input schema"),
        (second_bad_tool, "tool bad has a bad input schema"),
    ];
    for (turn, message) in cases {
        let error = build(&turn).unwrap_err();
        assert_eq!(
            h7_errors::Coded::code(&error).as_str(),
            "h7/backend_api_request",
            "{message}"
        );
        assert_eq!(error.to_string(), message);
        // Only a schema error has a cause: the SDK's reason is kept as the
        // source, not flattened into the message.
        let source = std::error::Error::source(&error);
        assert_eq!(
            source.is_some(),
            matches!(error, BuildError::ToolSchema { .. }),
            "{message}"
        );
        if let Some(source) = source {
            assert!(!message.contains(&source.to_string()), "{message}");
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
}

#[test]
fn empty_messages_and_empty_text_are_refused() {
    let hi = || UserBlock::Text("hi".into());
    let empty_user = turn(vec![ApiMessage::User(vec![])]);
    assert!(matches!(
        build(&empty_user).unwrap_err(),
        BuildError::EmptyMessage(0)
    ));
    let empty_text = turn(vec![ApiMessage::User(vec![
        hi(),
        UserBlock::Text(String::new()),
    ])]);
    assert!(matches!(
        build(&empty_text).unwrap_err(),
        BuildError::EmptyMessage(0)
    ));
    let empty_assistant = turn(vec![
        ApiMessage::User(vec![hi()]),
        ApiMessage::Assistant(vec![]),
    ]);
    assert!(matches!(
        build(&empty_assistant).unwrap_err(),
        BuildError::EmptyMessage(1)
    ));
    let empty_assistant_text = turn(vec![
        ApiMessage::User(vec![hi()]),
        ApiMessage::Assistant(vec![AssistantBlock::Text(String::new())]),
    ]);
    assert!(matches!(
        build(&empty_assistant_text).unwrap_err(),
        BuildError::EmptyMessage(1)
    ));
    // An empty tool result is fine: a command can print nothing.
    let quiet = turn(vec![ApiMessage::User(vec![UserBlock::ToolResult {
        tool_use_id: "toolu_1".into(),
        content: String::new(),
        is_error: false,
    }])]);
    assert!(build(&quiet).is_ok());
    assert_eq!(
        h7_errors::Coded::code(&BuildError::EmptyMessage(0)).as_str(),
        "h7/backend_api_request"
    );
}

#[test]
fn effort_names_are_the_sdk_levels() {
    use anthropic::types::messages::EffortLevel;
    // Every level the SDK knows parses to itself; nothing else parses.
    let known = EffortLevel::values()
        .iter()
        .map(|name| (*name, Some(*name)));
    let unknown = ["turbo", "", "Medium", " low"].map(|name| (name, None));
    for (name, parsed) in known.chain(unknown) {
        let got = Effort::parse(name).map(|effort| effort.level());
        assert_eq!(got.as_ref().map(EffortLevel::as_str), parsed, "{name:?}");
    }
}

#[test]
fn redacted_thinking_and_server_tool_blocks_go_back_unchanged() {
    let server_call = json!({"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "rust"}});
    let request = build(&turn(vec![
        ApiMessage::User(vec![UserBlock::Text("look it up".into())]),
        ApiMessage::Assistant(vec![
            AssistantBlock::RedactedThinking {
                data: "EncRypted".into(),
            },
            AssistantBlock::Raw(server_call.clone()),
            AssistantBlock::Text("Found it.".into()),
        ]),
        ApiMessage::User(vec![UserBlock::Text("thanks".into())]),
    ]))
    .unwrap();
    let body = serde_json::to_value(&request).unwrap();
    let blocks = &body["messages"][1]["content"];
    assert_eq!(
        blocks[0],
        json!({"type": "redacted_thinking", "data": "EncRypted"})
    );
    assert_eq!(blocks[1], server_call);
    assert_eq!(blocks[2]["text"], "Found it.");
}

#[test]
fn a_build_error_is_coded() {
    let e = BuildError::NoMessages;
    assert_eq!(h7_errors::Coded::code(&e), codes::typed::API_REQUEST);
    assert_eq!(h7_errors::Coded::code(&e).as_str(), codes::API_REQUEST);
    let next = h7_errors::Registry::builtin()
        .get(codes::typed::API_REQUEST)
        .unwrap()
        .next;
    assert_eq!(h7_errors::Coded::next_step(&e).as_deref(), Some(next));
}
