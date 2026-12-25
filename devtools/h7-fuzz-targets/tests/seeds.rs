//! Build the starting corpus from the same fixtures as the server tests.

use std::fs;
use std::io;
use std::path::Path;

use h7_fuzz_targets as targets;
use serde::Deserialize;
use serde_json::json;

fn seed_and_replay(
    name: &str,
    target: fn(&[u8]),
    inputs: impl IntoIterator<Item = impl AsRef<[u8]>>,
) -> io::Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fuzz/seeds")
        .join(name);
    fs::create_dir_all(&dir)?;
    // Only count and replay what this run wrote. A local fuzz run can add
    // thousands of other files to the same directory.
    let mut seeds = Vec::new();
    for (i, input) in inputs.into_iter().enumerate() {
        let path = dir.join(format!("seed-{i}"));
        fs::write(&path, input)?;
        seeds.push(path);
    }
    assert!(!seeds.is_empty(), "no seeds in {}", dir.display());
    for path in seeds {
        target(&fs::read(path)?);
    }
    Ok(())
}

#[test]
fn claude_fixtures() -> io::Result<()> {
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../server/h7-claude/tests/fixtures");
    let mut paths = Vec::new();
    for entry in fs::read_dir(fixtures)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "jsonl") {
            paths.push(path);
        }
    }
    paths.sort();
    let streams = paths
        .iter()
        .map(fs::read_to_string)
        .collect::<io::Result<Vec<_>>>()?;
    // Preserve parser state across each stream. The JSON helper takes one
    // line, including the lone and paired surrogates absent from the recordings.
    seed_and_replay("claude_lines", targets::claude_lines, &streams)?;
    let lines = streams.iter().flat_map(|stream| stream.lines()).chain([
        r#"{"t":"a\ud83d"}"#,
        r#"{"t":"\uDE00b"}"#,
        r#"{"t":"\ud83d\ude00"}"#,
    ]);
    seed_and_replay("lenient_json", targets::lenient_json, lines)
}

#[test]
fn saved_rules() -> io::Result<()> {
    // Include requests below the floor and a saved rule no approval could make.
    let examples = [
        json!({"tool": "Glob", "input": {"pattern": "*.rs"}, "rule": {"tool": "Glob"}}),
        json!({
            "tool": "Bash", "input": {"command": "git status --short"},
            "rule": {"command": {"tool": "Bash", "words": ["git", "status"]}}
        }),
        json!({
            "tool": "Bash", "input": {"command": "echo a && echo b"},
            "rule": {"command": {"tool": "Bash", "words": ["echo"]}}
        }),
        json!({
            "tool": "Edit", "input": {"file_path": "src/main.rs"},
            "rule": {"files": {"tool": "Edit", "dir": "src"}}
        }),
        json!({
            "tool": "Write", "input": {"file_path": ".git/config"},
            "rule": {"files": {"tool": "Write", "dir": ""}}
        }),
        json!({
            "tool": "WebFetch", "input": {"url": "https://docs.rs/serde"},
            "rule": {"host": {"tool": "WebFetch", "host": "docs.rs"}}
        }),
        json!({"tool": "Bash", "input": {"command": "echo hi"}, "rule": {"tool": "Bash"}}),
    ];
    // The target ignores malformed saved rules. Each seed must reach that check.
    for example in &examples {
        assert!(h7_core::Rule::deserialize(&example["rule"]).is_ok());
    }
    seed_and_replay(
        "rules",
        targets::rules,
        examples.iter().map(ToString::to_string),
    )
}

#[derive(Deserialize)]
struct Cases {
    case: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    input: Input,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Input {
    Text(String),
    Parts(Vec<String>),
}

#[test]
fn scrub_cases() -> Result<(), Box<dyn std::error::Error>> {
    let cases: Cases = toml::from_str(include_str!(
        "../../../server/h7-lua/tests/scrub/cases.toml"
    ))?;
    let inputs = cases.case.into_iter().map(|case| match case.input {
        Input::Text(text) => text,
        Input::Parts(parts) => parts.concat(),
    });
    seed_and_replay("scrub", targets::scrub, inputs)?;
    Ok(())
}

#[test]
fn backend_contract() -> io::Result<()> {
    use targets::contract;
    let stream: &[u8] = b"hi\r\nS\nthere\nm model\nsub text\nf failed\ne\n\xff\xfe\nlast";
    // The first two bytes of a lines or parser input pick its limit and
    // its chunk size.
    let framed: Vec<Vec<u8>> = [[4u8, 1], [8, 3], [31, 255], [0, 2]]
        .iter()
        .map(|head| [head.as_slice(), stream].concat())
        .collect();
    seed_and_replay("contract_lines", contract::contract_lines, &framed)?;
    seed_and_replay("contract_parser", contract::contract_parser, &framed)?;
    seed_and_replay(
        "contract_lenient",
        contract::contract_lenient,
        [
            r#"{"t":"a\ud83d"}"#,
            r#"{"t":"\uDE00b"}"#,
            r#"{"t":"\ud83d\ude00 \\ud83d \"x"}"#,
            r#"{"t":"\ud800\ud83d\ude00\udc00"}"#,
        ],
    )?;
    seed_and_replay(
        "contract_rpc",
        contract::contract_rpc,
        [
            r#"{"jsonrpc":"2.0","id":1,"method":"session/new","params":{}}"#,
            r#"{"id":"abc","method":"x"}"#,
            r#"{"method":"note","params":[1]}"#,
            r#"{"id":7,"result":{"ok":true}}"#,
            r#"{"id":8,"error":{"code":-32000,"message":"no","data":[1]}}"#,
            r#"{"id":9,"error":"bare"}"#,
            r#"{"id":-9223372036854775808,"result":null}"#,
            r#"{"id":"\ud83d","method":"lone"}"#,
        ],
    )?;
    seed_and_replay(
        "contract_event_json",
        contract::contract_event_json,
        [
            r#"{"type":"text_delta","text":"hi"}"#,
            r#"{"agent":"a1","type":"tool_call","id":"t","name":"Bash","input":{"command":"ls"}}"#,
            r#"{"type":"turn_ended","status":"completed","usage":{"input_tokens":1,"output_tokens":2,"cache_read_tokens":0,"cache_write_tokens":0,"raw":{"x":1.5}},"context_tokens":3,"context_window":4,"cost_usd":0.25,"duration_ms":5}"#,
            r#"{"type":"limits","session":0.5,"weekly":null,"resets_at_ms":10,"limited":true}"#,
            r#"{"type":"notice","level":"warn","code":"h7/x","text":"t","cause":"c"}"#,
            r#"{"type":"subagent_finished","id":"a2","status":"interrupted","result":""}"#,
        ],
    )?;
    // Op, agent, flags (and a summary length for the ops that take text).
    let ops: [&[u8]; 3] = [
        &[0, 0, 0, 0, 1, 0x11, 2, 1, 0, 3, 6, 0, 1, 1, 6, 0, 0],
        &[
            0, 1, 0x02, 0, 2, 0x11, 6, 0, 1, 3, 1, 0, 4, 2, 0, 100, 1, 2, 3,
        ],
        &[1, 4, 1, 5, 4, 7, 0, 4, 0x51, 2, 4, 0, 0, 6, 0, 1],
    ];
    seed_and_replay("contract_agents", contract::contract_agents, ops)
}

/// The `.jsonl` streams under `dir` (and its folders), sorted.
fn streams(dir: &str) -> io::Result<Vec<Vec<u8>>> {
    let mut paths = Vec::new();
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join(dir)];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                paths.push(path);
            }
        }
    }
    paths.sort();
    assert!(!paths.is_empty(), "no fixtures in {dir}");
    paths.iter().map(fs::read).collect()
}

/// Each stream under headers that reach every split, line limit,
/// oversized first line and parser option, plus streams spliced from two
/// recordings and cut mid-line.
fn backend_inputs(streams: &[Vec<u8>], extra: &[&[u8]]) -> Vec<Vec<u8>> {
    let heads: [[u8; 3]; 8] = [
        [0, 0, 0],
        [1, 7, 0x09],
        [2, 0, 0x12],
        [3, 5, 0x1b],
        [4, 99, 0x07],
        [1, 1, 0x0d],
        [3, 2, 0x16],
        [4, 0xc8, 0x1e],
    ];
    let mut bodies: Vec<Vec<u8>> = streams.to_vec();
    for (i, a) in streams.iter().enumerate() {
        let b = &streams[(i + 1) % streams.len()];
        bodies.push([&a[..a.len() / 2], &b[b.len() / 3..]].concat());
    }
    bodies.extend(extra.iter().map(|e| e.to_vec()));
    let mut inputs = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        for (j, head) in heads.iter().enumerate() {
            // Every head on the recordings; two per spliced or made-up one.
            if i < streams.len() || j % 4 == i % 4 {
                inputs.push([head.as_slice(), body].concat());
            }
        }
    }
    inputs
}

/// Lines no recording has: not JSON, not JSON-RPC, blank, CRLF, a
/// truncated object and invalid UTF-8.
const ODD_LINES: &[u8] =
    b"not json\n\n   \r\n{\"id\":\r\n[1,2]\n{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":1}\n\xff\xfe{}\n";

#[test]
fn codex_fixtures() -> io::Result<()> {
    let recorded = streams("../../server/backends/codex/tests/fixtures")?;
    let extra: [&[u8]; 3] = [
        ODD_LINES,
        br#"{"id":3,"method":"item/tool/call","params":{"threadId":"t"}}
{"id":4,"method":"item/commandExecution/requestApproval","params":{"threadId":"t","itemId":"c","kind":"writeStdin"}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"status":"failed","durationMs":5}}}
{"method":"error","params":{"threadId":"t","error":{"message":"busy","codexErrorInfo":"usageLimitExceeded"},"willRetry":false}}
"#,
        br#"{"id":1,"result":{"thread":{"id":"t9"}}}
{"method":"item/agentMessage/delta","params":{"threadId":"t","itemId":"m","delta":"other"}}
{"method":"turn/started","params":{"threadId":"t9","turn":{"id":"a"}}}
{"method":"turn/started","params":{"threadId":"t9","turn":{"id":"b"}}}
"#,
    ];
    seed_and_replay(
        "codex_lines",
        targets::backends::codex_lines,
        backend_inputs(&recorded, &extra),
    )
}

#[test]
fn acp_fixtures() -> io::Result<()> {
    let recorded = streams("../../server/backends/acp/tests/fixtures")?;
    let extra: [&[u8]; 3] = [
        ODD_LINES,
        br#"{"jsonrpc":"2.0","id":9,"method":"session/request_permission","params":{"toolCall":{"toolCallId":"c1"}}}
{"jsonrpc":"2.0","id":10,"method":"fs/read_text_file","params":{"sessionId":"s1"}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"cut"}}}}
"#,
        br#"{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s1"}}
{"jsonrpc":"2.0","id":5,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"c1"},"options":[]}}
{"jsonrpc":"2.0","id":5,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"c1"},"options":[]}}
{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"boom"}}
{"jsonrpc":"2.0","id":7,"result":{"stopReason":"refusal"}}
"#,
    ];
    seed_and_replay(
        "acp_lines",
        targets::backends::acp_lines,
        backend_inputs(&recorded, &extra),
    )
}
