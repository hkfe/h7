//! Proptest strategies that build ACP-shaped messages: `session/update`s
//! of every kind (and unknown ones), permission requests, other requests,
//! replies that do and do not end a turn, and junk. Ids, sessions and
//! texts come from small sets so that they collide.

use proptest::prelude::*;
use proptest::sample::select;
use serde_json::{Map, Value, json};

use super::harness::Step;

fn text() -> impl Strategy<Value = Value> {
    select(vec![
        "",
        "a",
        "ab",
        "a\nb",
        "a\n",
        "\n",
        "é",
        "日本",
        "x\u{0}y",
        "working",
        "working 50%",
    ])
    .prop_map(|s| json!(s))
}

/// Sometimes a string from `values`, sometimes another JSON type.
fn str_or_wrong(values: Vec<&'static str>) -> BoxedStrategy<Value> {
    prop_oneof![
        8 => select(values).prop_map(|s| json!(s)),
        1 => Just(Value::Null),
        1 => Just(json!(3)),
        1 => Just(json!(["x"])),
        1 => Just(json!({"x": 1})),
    ]
    .boxed()
}

/// An object of the fields that came out `Some`.
fn object(fields: Vec<(&'static str, Option<Value>)>) -> Value {
    let map: Map<String, Value> = fields
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v)))
        .collect();
    Value::Object(map)
}

pub fn content_block() -> BoxedStrategy<Value> {
    prop_oneof![
        6 => text().prop_map(|t| json!({"type": "text", "text": t})),
        1 => Just(json!({"type": "image", "mimeType": "image/png", "data": "AA=="})),
        1 => select(vec!["file:///a.rs", ""]).prop_map(|u| json!({"type": "resource_link", "uri": u, "name": "a"})),
        1 => Just(json!({"type": "resource", "resource": {"uri": "file:///b", "text": "b"}})),
        1 => Just(json!({"type": "audio"})),
        1 => Just(json!({"text": "no type"})),
        1 => Just(json!({"type": 5, "text": "t"})),
        1 => Just(json!({"type": "text", "text": 5})),
        1 => Just(Value::Null),
        1 => Just(json!("text")),
    ]
    .boxed()
}

fn tool_content_item() -> BoxedStrategy<Value> {
    prop_oneof![
        4 => content_block().prop_map(|c| json!({"type": "content", "content": c})),
        2 => proptest::option::of(select(vec!["a.rs", "/w/b.rs", ""]))
            .prop_map(|p| object(vec![("type", Some(json!("diff"))), ("path", p.map(|p| json!(p))),
                                      ("oldText", Some(json!("x"))), ("newText", Some(json!("y")))])),
        1 => Just(json!({"type": "terminal", "terminalId": "term1"})),
        1 => Just(json!({"type": "unknown"})),
        1 => Just(json!(7)),
    ]
    .boxed()
}

fn tool_content() -> BoxedStrategy<Value> {
    prop_oneof![
        6 => prop::collection::vec(tool_content_item(), 0..4).prop_map(Value::Array),
        1 => Just(Value::Null),
        1 => Just(json!("not a list")),
        1 => content_block(),
    ]
    .boxed()
}

fn raw_input() -> BoxedStrategy<Value> {
    prop_oneof![
        3 => select(vec!["ls", "cat notes", "rm -rf build"]).prop_map(|c| json!({"command": c})),
        1 => Just(json!({"file_path": "/w/kept.rs", "title": "own title"})),
        1 => Just(json!("ls")),
        1 => Just(json!(42)),
        1 => Just(json!([1, 2])),
        1 => Just(Value::Null),
    ]
    .boxed()
}

fn locations() -> BoxedStrategy<Value> {
    prop_oneof![
        3 => prop::collection::vec(
            select(vec!["/w/a.rs", "/w/old.rs", ""]).prop_map(|p| json!({"path": p, "line": 3})), 0..3)
            .prop_map(Value::Array),
        1 => Just(json!([{"line": 1}])),
        1 => Just(json!([{"path": 9}])),
        1 => Just(json!({"path": "/w/a.rs"})),
    ]
    .boxed()
}

fn tool_id() -> BoxedStrategy<Value> {
    str_or_wrong(vec!["t1", "t2", "t3", "h7:plan-1", ""])
}

fn kind() -> BoxedStrategy<Value> {
    str_or_wrong(vec![
        "execute",
        "read",
        "edit",
        "delete",
        "move",
        "search",
        "fetch",
        "think",
        "switch_mode",
        "other",
    ])
}

fn status() -> BoxedStrategy<Value> {
    str_or_wrong(vec![
        "pending",
        "in_progress",
        "completed",
        "failed",
        "done",
    ])
}

fn title() -> BoxedStrategy<Value> {
    str_or_wrong(vec!["ls", "Edit a.rs", "", "Thinking hard"])
}

fn tool_call_fields() -> impl Strategy<Value = Vec<(&'static str, Option<Value>)>> {
    (
        proptest::option::weighted(0.95, tool_id()),
        proptest::option::of(title()),
        proptest::option::of(kind()),
        proptest::option::of(status()),
        proptest::option::of(raw_input()),
        proptest::option::of(locations()),
        proptest::option::of(tool_content()),
    )
        .prop_map(|(id, title, kind, status, raw, locations, content)| {
            vec![
                ("toolCallId", id),
                ("title", title),
                ("kind", kind),
                ("status", status),
                ("rawInput", raw),
                ("locations", locations),
                ("content", content),
            ]
        })
}

fn plan_entry() -> BoxedStrategy<Value> {
    prop_oneof![
        4 => (text(), str_or_wrong(vec!["pending", "in_progress", "completed", "blocked"]))
            .prop_map(|(c, s)| json!({"content": c, "priority": "high", "status": s})),
        1 => Just(json!({"status": "completed"})),
        1 => Just(json!("entry")),
    ]
    .boxed()
}

/// One `params.update` of a `session/update`.
pub fn update() -> BoxedStrategy<Value> {
    let chunk = |kind: &'static str| {
        proptest::option::weighted(0.9, content_block())
            .prop_map(move |c| object(vec![("sessionUpdate", Some(json!(kind))), ("content", c)]))
            .boxed()
    };
    let tool = |kind: &'static str| {
        tool_call_fields()
            .prop_map(move |mut f| {
                f.insert(0, ("sessionUpdate", Some(json!(kind))));
                object(f)
            })
            .boxed()
    };
    let plan = prop_oneof![
        4 => prop::collection::vec(plan_entry(), 0..4).prop_map(Value::Array),
        1 => Just(Value::Null),
        1 => Just(json!("entries")),
    ]
    .prop_map(|entries| json!({"sessionUpdate": "plan", "entries": entries}))
    .boxed();
    let mode = str_or_wrong(vec!["default", "yolo", ""])
        .prop_map(|m| json!({"sessionUpdate": "current_mode_update", "currentModeId": m}))
        .boxed();
    let odd = select(vec![
        json!({"sessionUpdate": "available_commands_update", "availableCommands": []}),
        json!({"sessionUpdate": "x_new_kind", "content": {"type": "text", "text": "?"}}),
        json!({"content": {"type": "text", "text": "no kind"}}),
        json!({"sessionUpdate": 3}),
        Value::Null,
        json!(["update"]),
    ])
    .boxed();
    prop_oneof![
        5 => chunk("agent_message_chunk"),
        4 => chunk("agent_thought_chunk"),
        1 => chunk("user_message_chunk"),
        4 => tool("tool_call"),
        5 => tool("tool_call_update"),
        2 => plan,
        2 => mode,
        3 => odd,
    ]
    .boxed()
}

fn session() -> BoxedStrategy<Option<Value>> {
    prop_oneof![
        8 => Just(Some(json!("s1"))),
        2 => Just(Some(json!("other"))),
        1 => Just(None),
        1 => Just(Some(json!(1))),
    ]
    .boxed()
}

fn rpc_id() -> BoxedStrategy<Value> {
    prop_oneof![
        6 => (1i64..8).prop_map(|n| json!(n)),
        2 => select(vec!["p1", "p2", "1"]).prop_map(|s| json!(s)),
        1 => Just(json!(-1)),
    ]
    .boxed()
}

fn option() -> BoxedStrategy<Value> {
    (
        select(vec!["a", "r", "always", "never"]),
        str_or_wrong(vec![
            "allow_once",
            "allow_always",
            "reject_once",
            "reject_always",
        ]),
        any::<bool>(),
    )
        .prop_map(|(id, kind, has_id)| {
            object(vec![
                ("optionId", has_id.then(|| json!(id))),
                ("name", Some(json!("N"))),
                ("kind", Some(kind)),
            ])
        })
        .boxed()
}

fn permission_request() -> BoxedStrategy<Value> {
    (
        rpc_id(),
        session(),
        prop_oneof![
            4 => tool_call_fields().prop_map(object),
            2 => tool_id().prop_map(|id| json!({"toolCallId": id})),
            1 => Just(Value::Null),
        ],
        prop_oneof![
            4 => prop::collection::vec(option(), 0..4).prop_map(Value::Array),
            1 => Just(Value::Null),
        ],
    )
        .prop_map(|(id, session, tool_call, options)| {
            let params = object(vec![("sessionId", session), ("toolCall", Some(tool_call)), ("options", Some(options))]);
            json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": params})
        })
        .boxed()
}

fn stop_reason() -> BoxedStrategy<Value> {
    str_or_wrong(vec![
        "end_turn",
        "cancelled",
        "refusal",
        "max_tokens",
        "max_turn_requests",
        "other",
    ])
}

/// A reply to one of H7's requests.
fn reply() -> BoxedStrategy<Value> {
    prop_oneof![
        4 => (1i64..8, stop_reason()).prop_map(|(id, r)| json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": r}})),
        2 => (1i64..8, select(vec!["s1", "s2"])).prop_map(|(id, s)| json!({"jsonrpc": "2.0", "id": id, "result": {"sessionId": s}})),
        1 => (1i64..8).prop_map(|id| json!({"jsonrpc": "2.0", "id": id, "result": null})),
        1 => (1i64..8).prop_map(|id| json!({"jsonrpc": "2.0", "id": id, "result": {}})),
        2 => (1i64..8, prop_oneof![
            Just(json!({"code": -32000, "message": "boom"})),
            Just(json!({"code": -32602, "message": "bad", "data": {"x": 1}})),
            Just(json!({"message": "no code"})),
            Just(json!({"code": 5})),
            Just(json!({"code": "x", "message": 3})),
            Just(json!("text error")),
            Just(Value::Null),
        ]).prop_map(|(id, e)| json!({"jsonrpc": "2.0", "id": id, "error": e})),
        1 => (1i64..8).prop_map(|id| json!({"jsonrpc": "2.0", "id": id, "error": null, "result": {"stopReason": "end_turn"}})),
        1 => select(vec!["p1", "2"]).prop_map(|id| json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}})),
    ]
    .boxed()
}

/// Lines no ACP agent should write.
fn junk() -> BoxedStrategy<String> {
    select(vec![
        "{oops",
        "[1,2]",
        "\"just a string\"",
        "null",
        "{}",
        "   ",
        "\u{a0}{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"stopReason\":\"end_turn\"}}\u{a0}",
        "{\"jsonrpc\":\"2.0\",\"id\":null,\"method\":\"session/update\",\"params\":{\"sessionId\":\"s1\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"null id\"}}}}",
        "{\"jsonrpc\":\"2.0\",\"id\":1.5,\"result\":{}}",
        "{\"jsonrpc\":\"2.0\",\"id\":2}",
        "{\"jsonrpc\":\"2.0\",\"id\":18446744073709551615,\"result\":{\"stopReason\":\"end_turn\"}}",
        "{\"jsonrpc\":\"2.0\",\"method\":7}",
        "{\"jsonrpc\":\"2.0\",\"id\":true,\"method\":\"session/request_permission\"}",
        "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s1\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"cut \\ud83d\"}}}}",
        "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s1\",\"update\":{\"sessionUpdate\":\"agent_thought_chunk\",\"content\":{\"type\":\"text\",\"text\":\"pair \\ud83d\\ude00\"}}}}",
    ])
    .prop_map(String::from)
    .boxed()
}

/// One line an ACP agent might write.
pub fn line() -> BoxedStrategy<String> {
    prop_oneof![
        10 => (session(), update()).prop_map(|(session, update)| {
            let params = object(vec![("sessionId", session), ("update", Some(update))]);
            json!({"jsonrpc": "2.0", "method": "session/update", "params": params}).to_string()
        }),
        3 => permission_request().prop_map(|v| v.to_string()),
        1 => (rpc_id(), select(vec!["fs/read_text_file", "terminal/create", "x/other"]))
            .prop_map(|(id, m)| json!({"jsonrpc": "2.0", "id": id, "method": m, "params": {"sessionId": "s1"}}).to_string()),
        1 => select(vec!["session/cancel", "x/notify"])
            .prop_map(|m| json!({"jsonrpc": "2.0", "method": m, "params": {"sessionId": "s1"}}).to_string()),
        3 => reply().prop_map(|v| v.to_string()),
        1 => junk(),
    ]
    .boxed()
}

/// A stream an agent might write after `session/new`: the session's reply
/// first, sometimes.
pub fn lines() -> impl Strategy<Value = Vec<String>> {
    (any::<bool>(), prop::collection::vec(line(), 0..40)).prop_map(|(opened, mut lines)| {
        if opened {
            lines.insert(
                0,
                json!({"jsonrpc": "2.0", "id": 1, "result": {"sessionId": "s1"}}).to_string(),
            );
        }
        lines
    })
}

/// A scripted run: lines, and H7 sending prompts between them.
pub fn script() -> impl Strategy<Value = Vec<Step>> {
    prop::collection::vec(
        prop_oneof![
            8 => line().prop_map(|l| Step::Bytes(format!("{l}\n").into_bytes())),
            1 => (1i64..8).prop_map(Step::Prompt),
        ],
        0..40,
    )
}

/// The session the parser starts with.
pub fn start_session() -> impl Strategy<Value = Option<&'static str>> {
    prop_oneof![Just(None), Just(Some("s1"))]
}

/// Piece sizes for cutting a stream.
pub fn sizes() -> impl Strategy<Value = Vec<usize>> {
    prop::collection::vec(1usize..64, 1..8)
}

/// Any JSON, nested a little, for the pure helpers.
pub fn any_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        select(vec![
            "text",
            "resource_link",
            "allow_once",
            "reject_once",
            "execute",
            "a",
            ""
        ])
        .prop_map(|s| json!(s)),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::vec(
                (
                    select(vec![
                        "type",
                        "text",
                        "uri",
                        "options",
                        "optionId",
                        "kind",
                        "title",
                        "toolCallId",
                        "rawInput",
                        "locations",
                        "path"
                    ]),
                    inner
                ),
                0..5,
            )
            .prop_map(|pairs| Value::Object(
                pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
            )),
        ]
    })
}
