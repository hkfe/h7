//! Seed corpora for the 0.6 backend line parser targets (`codex_lines`,
//! `acp_lines`), built from the backends' recorded fixtures.
//!
//! Nightly only (`#[ignore = "nightly"]`): each test writes
//! `devtools/fuzz/seeds/<target>` and replays every input through the
//! target. Run them with
//! `cargo test -p h7-fuzz-targets --test seeds_backends -- --ignored`;
//! the nightly fuzz job must do so before it fuzzes these targets, or
//! they start from an empty seed folder.

use std::fs;
use std::io;
use std::path::Path;

use h7_fuzz_targets as targets;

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
#[ignore = "nightly"]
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
#[ignore = "nightly"]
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
