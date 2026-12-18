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
