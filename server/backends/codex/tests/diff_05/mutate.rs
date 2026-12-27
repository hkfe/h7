//! Mutations of fixture lines and streams, and proptest strategies that
//! build codex-shaped JSON-RPC lines.

use proptest::prelude::*;
use serde_json::{Map, Value, json};

/// One step into a JSON value.
#[derive(Debug, Clone)]
pub enum Step {
    Key(String),
    Index(usize),
}

/// Every node under the root, parents before children.
pub fn paths(value: &Value) -> Vec<Vec<Step>> {
    fn walk(value: &Value, prefix: &mut Vec<Step>, out: &mut Vec<Vec<Step>>) {
        match value {
            Value::Object(fields) => {
                for (key, child) in fields {
                    prefix.push(Step::Key(key.clone()));
                    out.push(prefix.clone());
                    walk(child, prefix, out);
                    prefix.pop();
                }
            }
            Value::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    prefix.push(Step::Index(index));
                    out.push(prefix.clone());
                    walk(child, prefix, out);
                    prefix.pop();
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, &mut Vec::new(), &mut out);
    out
}

pub fn name(path: &[Step]) -> String {
    path.iter()
        .map(|step| match step {
            Step::Key(key) => format!("/{key}"),
            Step::Index(index) => format!("/{index}"),
        })
        .collect()
}

fn at<'a>(value: &'a Value, path: &[Step]) -> &'a Value {
    path.iter().fold(value, |node, step| match step {
        Step::Key(key) => &node[key.as_str()],
        Step::Index(index) => &node[*index],
    })
}

fn at_mut<'a>(value: &'a mut Value, path: &[Step]) -> Option<&'a mut Value> {
    let mut node = value;
    for step in path {
        node = match step {
            Step::Key(key) => node.get_mut(key.as_str())?,
            Step::Index(index) => node.get_mut(*index)?,
        };
    }
    Some(node)
}

/// `value` without the node at `path`.
pub fn removed(value: &Value, path: &[Step]) -> Value {
    let mut value = value.clone();
    if let Some((last, parent)) = path.split_last()
        && let Some(parent) = at_mut(&mut value, parent)
    {
        match (parent, last) {
            (Value::Object(fields), Step::Key(key)) => {
                fields.remove(key);
            }
            (Value::Array(items), Step::Index(index)) if *index < items.len() => {
                items.remove(*index);
            }
            _ => {}
        }
    }
    value
}

/// `value` with `node` at `path`.
pub fn replaced(value: &Value, path: &[Step], node: Value) -> Value {
    let mut value = value.clone();
    if let Some(slot) = at_mut(&mut value, path) {
        *slot = node;
    }
    value
}

/// A value of another JSON type than `value`'s.
pub fn wrong_type(value: &Value) -> Value {
    match value {
        Value::Null => json!("x"),
        Value::Bool(_) => json!("true"),
        Value::Number(_) => json!("1"),
        Value::String(_) => json!(1),
        Value::Array(_) => json!({}),
        Value::Object(_) => json!([]),
    }
}

/// `value` as JSON text with every object's keys in reverse order (of
/// the map's own order: sorted, or as read with `preserve_order`).
pub fn reversed_keys(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(fields) => {
                out.push('{');
                for (at, (key, child)) in fields.iter().rev().enumerate() {
                    if at > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(key.clone()).to_string());
                    out.push(':');
                    write(child, out);
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (at, child) in items.iter().enumerate() {
                    if at > 0 {
                        out.push(',');
                    }
                    write(child, out);
                }
                out.push(']');
            }
            _ => out.push_str(&value.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

/// Named variants of one line (without its line end).
pub fn line_variants(line: &str) -> Vec<(String, Vec<u8>)> {
    let bytes = line.as_bytes();
    let mut out: Vec<(String, Vec<u8>)> = (0..bytes.len())
        .map(|at| (format!("cut at byte {at}"), bytes[..at].to_vec()))
        .collect();
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return out;
    };
    let mut push = |name: String, value: Value| out.push((name, value.to_string().into_bytes()));
    for path in paths(&value) {
        let at_path = name(&path);
        let node = at(&value, &path);
        push(format!("{at_path} dropped"), removed(&value, &path));
        push(
            format!("{at_path} null"),
            replaced(&value, &path, Value::Null),
        );
        push(
            format!("{at_path} wrong type"),
            replaced(&value, &path, wrong_type(node)),
        );
        if node.is_number() {
            for number in [
                json!(-1),
                json!(1.5),
                json!(0),
                json!(1e300),
                json!(u64::MAX),
            ] {
                push(
                    format!("{at_path} = {number}"),
                    replaced(&value, &path, number),
                );
            }
        }
        if let Some(items) = node.as_array()
            && items.len() > 1
        {
            let reversed = items.iter().rev().cloned().collect();
            push(
                format!("{at_path} reversed"),
                replaced(&value, &path, Value::Array(reversed)),
            );
        }
    }
    if value["method"].is_string() {
        push(
            "unknown method".into(),
            replaced(
                &value,
                &[Step::Key("method".into())],
                json!("codex/unknownMethod"),
            ),
        );
        push(
            "empty method".into(),
            replaced(&value, &[Step::Key("method".into())], json!("")),
        );
    }
    for root in [Value::Null, json!([]), json!({}), json!("x"), json!(5)] {
        push(format!("root {root}"), root);
    }
    out.push(("keys reversed".into(), reversed_keys(&value).into_bytes()));
    out
}

/// A stream of lines, each with its line end (the last may have none).
#[derive(Debug, Clone)]
pub struct Case {
    pub name: String,
    pub lines: Vec<Vec<u8>>,
}

fn ended(line: &[u8], end: &[u8]) -> Vec<u8> {
    [line, end].concat()
}

/// Every mutation of `fixture` (its lines without line ends): each line
/// variant in place, each line twice, CRLF ends, blank lines, no final
/// line end.
pub fn cases(fixture: &[String]) -> Vec<Case> {
    let plain: Vec<Vec<u8>> = fixture.iter().map(|l| ended(l.as_bytes(), b"\n")).collect();
    let with = |at: usize, lines: Vec<Vec<u8>>| {
        let mut all = plain[..at].to_vec();
        all.extend(lines);
        all.extend_from_slice(&plain[at + 1..]);
        all
    };
    let mut out = vec![Case {
        name: "as recorded".into(),
        lines: plain.clone(),
    }];
    for (at, line) in fixture.iter().enumerate() {
        for (name, bytes) in line_variants(line) {
            out.push(Case {
                name: format!("line {at}: {name}"),
                lines: with(at, vec![ended(&bytes, b"\n")]),
            });
        }
        let this = ended(line.as_bytes(), b"\n");
        out.push(Case {
            name: format!("line {at}: twice"),
            lines: with(at, vec![this.clone(), this.clone()]),
        });
        out.push(Case {
            name: format!("line {at}: CRLF"),
            lines: with(at, vec![ended(line.as_bytes(), b"\r\n")]),
        });
        for blank in [&b"\n"[..], b"\r\n", b" \t \n", b"\r\r\n"] {
            out.push(Case {
                name: format!("line {at}: after {blank:?}"),
                lines: with(at, vec![blank.to_vec(), this.clone()]),
            });
        }
    }
    let crlf: Vec<Vec<u8>> = fixture
        .iter()
        .map(|l| ended(l.as_bytes(), b"\r\n"))
        .collect();
    out.push(Case {
        name: "CRLF throughout".into(),
        lines: crlf,
    });
    let mut open = plain.clone();
    if let Some(last) = open.last_mut() {
        last.pop();
    }
    out.push(Case {
        name: "no final line end".into(),
        lines: open,
    });
    out
}

/// A line of exactly `len` bytes that is a valid `item/agentMessage/delta`
/// of thread `t` (`len` at least 80).
pub fn delta_of_len(len: usize) -> Vec<u8> {
    let head =
        br#"{"method":"item/agentMessage/delta","params":{"threadId":"t","itemId":"m","delta":""#;
    let tail = br#""}}"#;
    let pad = len - head.len() - tail.len();
    let mut line = Vec::with_capacity(len);
    line.extend_from_slice(head);
    line.resize(head.len() + pad, b'x');
    line.extend_from_slice(tail);
    line
}

// ---- proptest strategies ----

const KEYS: &[&str] = &[
    "id",
    "type",
    "text",
    "summary",
    "content",
    "command",
    "cwd",
    "status",
    "exitCode",
    "aggregatedOutput",
    "changes",
    "path",
    "kind",
    "diff",
    "server",
    "tool",
    "arguments",
    "error",
    "message",
    "result",
    "query",
    "results",
    "delta",
    "itemId",
    "threadId",
    "turnId",
    "last",
    "totalTokens",
    "inputTokens",
    "outputTokens",
    "cachedInputTokens",
    "modelContextWindow",
    "durationMs",
    "codexErrorInfo",
    "reason",
    "permissions",
    "questions",
    "options",
    "label",
    "description",
];

fn text() -> BoxedStrategy<String> {
    prop_oneof![
        3 => prop::sample::select(vec![
            "", "a", "t", "other", "Check files.", "line\nnext", "é", "🙂", "\u{0}", "\"q\"", "\\u",
        ])
        .prop_map(str::to_owned),
        1 => any::<String>(),
    ]
    .boxed()
}

fn text_value() -> BoxedStrategy<Value> {
    text().prop_map(Value::from).boxed()
}

fn number() -> BoxedStrategy<Value> {
    prop_oneof![
        3 => (0u64..2_000).prop_map(Value::from),
        1 => any::<u64>().prop_map(Value::from),
        1 => any::<i64>().prop_map(Value::from),
        1 => any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Value::from),
    ]
    .boxed()
}

fn leaf() -> BoxedStrategy<Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        number(),
        text_value(),
    ]
    .boxed()
}

/// Any JSON, with keys Codex uses.
fn any_json() -> BoxedStrategy<Value> {
    leaf()
        .prop_recursive(3, 24, 4, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
                prop::collection::vec((prop::sample::select(KEYS), inner), 0..4).prop_map(
                    |fields| {
                        Value::Object(
                            fields
                                .into_iter()
                                .map(|(key, value)| (key.to_owned(), value))
                                .collect(),
                        )
                    }
                ),
            ]
        })
        .boxed()
}

/// `strategy`, or now and then any other JSON.
fn loose(strategy: BoxedStrategy<Value>) -> BoxedStrategy<Value> {
    prop_oneof![6 => strategy, 1 => any_json()].boxed()
}

fn pick(values: &[&'static str]) -> BoxedStrategy<Value> {
    prop::sample::select(values.to_vec())
        .prop_map(Value::from)
        .boxed()
}

/// An object with each field mostly present, its value mostly as given.
fn fields(spec: Vec<(&'static str, BoxedStrategy<Value>)>) -> BoxedStrategy<Value> {
    spec.into_iter()
        .map(|(key, strategy)| {
            prop::option::weighted(0.85, loose(strategy))
                .prop_map(move |value| value.map(|value| (key.to_owned(), value)))
                .boxed()
        })
        .collect::<Vec<_>>()
        .prop_map(|fields| Value::Object(fields.into_iter().flatten().collect::<Map<_, _>>()))
        .boxed()
}

fn item_id() -> BoxedStrategy<Value> {
    pick(&["r", "c", "p1", "p2", "m", "x"])
}

fn request_id() -> BoxedStrategy<Value> {
    prop_oneof![
        4 => prop_oneof![Just(json!(1)), Just(json!(7)), Just(json!("q")), Just(json!("7"))],
        1 => leaf(),
    ]
    .boxed()
}

fn texts() -> BoxedStrategy<Value> {
    prop::collection::vec(loose(text_value()), 0..3)
        .prop_map(Value::Array)
        .boxed()
}

fn changes() -> BoxedStrategy<Value> {
    prop::collection::vec(
        fields(vec![
            ("path", text_value()),
            (
                "kind",
                fields(vec![("type", pick(&["add", "delete", "update"]))]),
            ),
            ("diff", text_value()),
        ]),
        0..3,
    )
    .prop_map(Value::Array)
    .boxed()
}

fn item() -> BoxedStrategy<Value> {
    fields(vec![
        ("id", item_id()),
        (
            "type",
            pick(&[
                "agentMessage",
                "reasoning",
                "commandExecution",
                "fileChange",
                "mcpToolCall",
                "webSearch",
                "contextCompaction",
                "userMessage",
                "plan",
            ]),
        ),
        ("text", text_value()),
        ("summary", texts()),
        ("command", text_value()),
        ("cwd", text_value()),
        (
            "status",
            pick(&["inProgress", "completed", "failed", "declined"]),
        ),
        (
            "exitCode",
            prop_oneof![Just(json!(0)), Just(json!(1)), number()].boxed(),
        ),
        ("aggregatedOutput", text_value()),
        ("changes", changes()),
        ("server", text_value()),
        ("tool", text_value()),
        ("arguments", any_json()),
        ("error", fields(vec![("message", text_value())])),
        ("result", any_json()),
        ("query", text_value()),
        ("results", any_json()),
    ])
}

fn window() -> BoxedStrategy<Value> {
    fields(vec![
        (
            "usedPercent",
            prop_oneof![
                (0u64..=250).prop_map(Value::from),
                (-10.0f64..250.0).prop_map(Value::from)
            ]
            .boxed(),
        ),
        (
            "windowDurationMins",
            prop_oneof![Just(json!(300)), Just(json!(10080)), Just(json!(60))].boxed(),
        ),
        (
            "resetsAt",
            prop_oneof![
                (1_700_000_000u64..1_800_000_000).prop_map(Value::from),
                (1_700_000_000_000u64..1_800_000_000_000).prop_map(Value::from),
                number(),
            ]
            .boxed(),
        ),
    ])
}

fn turn() -> BoxedStrategy<Value> {
    fields(vec![
        ("id", pick(&["a", "b"])),
        (
            "status",
            pick(&["completed", "failed", "interrupted", "inProgress"]),
        ),
        ("durationMs", number()),
        (
            "error",
            fields(vec![
                ("message", text_value()),
                ("codexErrorInfo", pick(&["usageLimitExceeded", "other"])),
            ]),
        ),
    ])
}

fn notification(
    method: BoxedStrategy<Value>,
    params: BoxedStrategy<Value>,
) -> BoxedStrategy<Value> {
    let thread = prop_oneof![
        4 => Just(Some(json!("t"))),
        1 => Just(Some(json!("other"))),
        1 => Just(None),
        1 => leaf().prop_map(Some),
    ];
    (method, thread, params)
        .prop_map(|(method, thread, mut params)| {
            if let (Some(thread), Some(fields)) = (thread, params.as_object_mut()) {
                fields.insert("threadId".into(), thread);
            }
            json!({"method": method, "params": params})
        })
        .boxed()
}

fn named(method: &'static str, params: BoxedStrategy<Value>) -> BoxedStrategy<Value> {
    notification(Just(json!(method)).boxed(), params)
}

fn request(method: BoxedStrategy<Value>, params: BoxedStrategy<Value>) -> BoxedStrategy<Value> {
    (request_id(), method, params)
        .prop_map(|(id, method, params)| json!({"id": id, "method": method, "params": params}))
        .boxed()
}

fn notifications() -> BoxedStrategy<Value> {
    let delta = || fields(vec![("itemId", item_id()), ("delta", text_value())]);
    prop_oneof![
        named("item/agentMessage/delta", delta()),
        named("item/reasoning/summaryTextDelta", delta()),
        named("item/reasoning/textDelta", delta()),
        named("item/commandExecution/outputDelta", delta()),
        named(
            "item/fileChange/patchUpdated",
            fields(vec![("itemId", item_id()), ("changes", changes())])
        ),
        named("item/started", fields(vec![("item", item())])),
        named("item/completed", fields(vec![("item", item())])),
        named(
            "thread/tokenUsage/updated",
            fields(vec![(
                "tokenUsage",
                fields(vec![
                    (
                        "last",
                        fields(vec![
                            ("inputTokens", number()),
                            ("cachedInputTokens", number()),
                            ("outputTokens", number()),
                            ("totalTokens", number()),
                        ])
                    ),
                    ("modelContextWindow", number()),
                ])
            )])
        ),
        named("turn/started", fields(vec![("turn", turn())])),
        named("turn/completed", fields(vec![("turn", turn())])),
        named("thread/compacted", fields(vec![])),
        named(
            "error",
            fields(vec![
                (
                    "error",
                    fields(vec![
                        ("message", text_value()),
                        ("codexErrorInfo", pick(&["usageLimitExceeded", "other"])),
                    ])
                ),
                ("willRetry", any::<bool>().prop_map(Value::from).boxed()),
            ])
        ),
        named(
            "account/rateLimits/updated",
            fields(vec![(
                "rateLimits",
                fields(vec![
                    ("limitId", pick(&["codex", "CODEX", "other"])),
                    ("primary", window()),
                    ("secondary", window()),
                    (
                        "credits",
                        fields(vec![
                            ("hasCredits", any::<bool>().prop_map(Value::from).boxed()),
                            ("unlimited", any::<bool>().prop_map(Value::from).boxed()),
                        ])
                    ),
                    (
                        "rateLimitReachedType",
                        pick(&[
                            "rate_limit_reached",
                            "workspace_owner_credits_depleted",
                            "workspace_member_usage_limit_reached",
                            "other",
                        ])
                    ),
                ])
            )])
        ),
        named(
            "serverRequest/resolved",
            fields(vec![("requestId", request_id())])
        ),
        named(
            "thread/started",
            fields(vec![("thread", fields(vec![("id", pick(&["t", "t2"]))]))])
        ),
        notification(
            pick(&[
                "thread/status/changed",
                "turn/diff/updated",
                "turn/plan/updated",
                "skills/changed",
                "item/reasoning/summaryPartAdded",
                "mcpServer/startupStatus/updated",
                "account/updated",
                "codex/unknownMethod",
            ]),
            any_json()
        ),
    ]
    .boxed()
}

fn requests() -> BoxedStrategy<Value> {
    let approval = |method: &'static str| Just(json!(method)).boxed();
    prop_oneof![
        request(
            approval("item/commandExecution/requestApproval"),
            fields(vec![
                ("itemId", item_id()),
                ("kind", pick(&["writeStdin", "exec"])),
                (
                    "networkApprovalContext",
                    prop_oneof![3 => Just(Value::Null), 1 => any_json()].boxed()
                ),
                ("command", text_value()),
                ("cwd", text_value()),
                ("reason", text_value()),
            ])
        ),
        request(
            approval("item/fileChange/requestApproval"),
            fields(vec![
                ("itemId", item_id()),
                (
                    "grantRoot",
                    prop_oneof![3 => Just(Value::Null), 1 => text_value()].boxed()
                ),
                ("reason", text_value()),
            ])
        ),
        request(
            approval("item/permissions/requestApproval"),
            fields(vec![("itemId", item_id()), ("permissions", any_json())])
        ),
        request(
            approval("item/tool/requestUserInput"),
            fields(vec![
                ("itemId", item_id()),
                (
                    "questions",
                    prop::collection::vec(
                        fields(vec![
                            ("id", pick(&["fmt", "out"])),
                            ("header", text_value()),
                            ("question", text_value()),
                            (
                                "options",
                                prop::collection::vec(
                                    fields(vec![
                                        ("label", text_value()),
                                        ("description", text_value()),
                                    ]),
                                    0..3
                                )
                                .prop_map(Value::Array)
                                .boxed()
                            ),
                        ]),
                        0..3
                    )
                    .prop_map(Value::Array)
                    .boxed()
                ),
            ])
        ),
        request(
            pick(&["attestation/generate", "item/agentMessage/delta"]),
            any_json()
        ),
    ]
    .boxed()
}

fn responses() -> BoxedStrategy<Value> {
    prop_oneof![
        (request_id(), any_json()).prop_map(|(id, result)| json!({"id": id, "result": result})),
        (request_id(), any_json()).prop_map(|(id, error)| json!({"id": id, "error": error})),
        request_id().prop_map(|id| json!({"id": id})),
    ]
    .boxed()
}

/// One codex-shaped line (no line end), sometimes broken.
pub fn line() -> BoxedStrategy<Vec<u8>> {
    let message = prop_oneof![
        8 => notifications(),
        3 => requests(),
        1 => responses(),
        1 => any_json(),
    ]
    .boxed();
    prop_oneof![
        10 => message.clone().prop_map(|m| m.to_string().into_bytes()),
        1 => message.clone().prop_map(|m| reversed_keys(&m).into_bytes()),
        1 => (message, any::<prop::sample::Index>()).prop_map(|(m, cut)| {
            let bytes = m.to_string().into_bytes();
            let at = cut.index(bytes.len() + 1);
            bytes[..at].to_vec()
        }),
        1 => any::<String>().prop_map(|s| s.replace(['\n', '\r'], "").into_bytes()),
    ]
    .boxed()
}

/// What a generated session does.
#[derive(Debug, Clone)]
pub enum Op {
    /// Bytes from Codex: whole lines, each with its end (the last op's
    /// may have none).
    Line(Vec<u8>),
    /// H7 queued the reply to this request (`Mapper::answered`).
    Answer(String),
}

pub fn ops() -> BoxedStrategy<Vec<Op>> {
    let op = prop_oneof![
        8 => (line(), any::<bool>()).prop_map(|(line, crlf)| {
            Op::Line(ended(&line, if crlf { b"\r\n" } else { b"\n" }))
        }),
        1 => pick(&["codex-n1", "codex-n7", "codex-sq", "codex-s7"])
            .prop_map(|key| Op::Answer(key.as_str().unwrap_or_default().to_owned())),
    ];
    (prop::collection::vec(op, 1..16), any::<bool>())
        .prop_map(|(mut ops, open)| {
            // Now and then the stream ends without a final line end.
            if open && let Some(Op::Line(last)) = ops.last_mut() {
                while matches!(last.last(), Some(b'\n' | b'\r')) {
                    last.pop();
                }
            }
            ops
        })
        .boxed()
}
