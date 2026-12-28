//! Claude Code's helper calls: the flags that keep a one-off call from
//! running tools, hooks or folder settings, and how its JSON output reads.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_claude::ClaudeBackend;
use h7_backend_claude::helper::{
    MAX_OUTPUT_TOKENS, MAX_THINKING_TOKENS, NO_HOOKS, OUTPUT_FLOOR, helper_answer,
};
use h7_backend_runtime::helper::{HelperAsk, HelperCli, HelperError};

fn ask(max_tokens: u32, system: Option<&str>) -> HelperAsk {
    HelperAsk {
        model: "haiku".into(),
        prompt: "Name this chat".into(),
        system: system.map(String::from),
        max_tokens,
    }
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].as_str())
}

#[test]
fn a_helper_call_runs_headless_with_no_tools_hooks_or_folder_settings() {
    let claude = ClaudeBackend::new().unwrap();
    let spec = claude.launch(&ask(100, None), Path::new("/work"), None);
    assert_eq!(spec.program, Path::new("claude"));
    assert_eq!(spec.cwd, Path::new("/work"));
    assert!(spec.args.iter().any(|a| a == "-p"));
    assert_eq!(flag(&spec.args, "--model"), Some("haiku"));
    assert_eq!(flag(&spec.args, "--output-format"), Some("json"));
    assert_eq!(flag(&spec.args, "--tools"), Some(""));
    assert_eq!(flag(&spec.args, "--setting-sources"), Some("user"));
    assert_eq!(flag(&spec.args, "--settings"), Some(NO_HOOKS));
    assert!(spec.args.iter().any(|a| a == "--strict-mcp-config"));
    assert!(spec.args.iter().any(|a| a == "--no-session-persistence"));
    assert_eq!(flag(&spec.args, "--system-prompt-file"), None);
    assert!(spec.hint.is_some(), "a missing CLI names how to install it");
}

#[test]
fn a_system_prompt_goes_in_a_file() {
    let claude = ClaudeBackend::new().unwrap();
    let file = Path::new("/tmp/h7-helper-1.txt");
    let spec = claude.launch(&ask(100, Some("Be brief")), Path::new("/work"), Some(file));
    assert_eq!(
        flag(&spec.args, "--system-prompt-file"),
        Some(file.display().to_string().as_str())
    );
    assert!(!spec.args.iter().any(|a| a.contains("Be brief")));
}

#[test]
fn the_output_cap_never_goes_under_the_floor_and_thinking_is_off() {
    let claude = ClaudeBackend::new().unwrap();
    for (max_tokens, cap) in [(10, OUTPUT_FLOOR), (OUTPUT_FLOOR + 1, OUTPUT_FLOOR + 1)] {
        let spec = claude.launch(&ask(max_tokens, None), Path::new("/work"), None);
        assert_eq!(
            spec.env.get(MAX_OUTPUT_TOKENS),
            Some(&Some(cap.to_string())),
            "max_tokens {max_tokens}"
        );
        assert_eq!(spec.env.get(MAX_THINKING_TOKENS), Some(&Some("0".into())));
    }
}

#[test]
fn a_call_that_names_no_model_uses_haiku() {
    assert_eq!(ClaudeBackend::new().unwrap().small_model(), "haiku");
}

#[test]
fn an_answer_is_the_trimmed_text_of_a_successful_result() {
    let one = r#"{"type":"result","subtype":"success","is_error":false,"result":" Hi "}"#;
    // `verbose` in the user's settings prints every message as an array.
    let all = r#"[{"type":"system","subtype":"init"},{"type":"assistant"},{"type":"result","subtype":"success","is_error":false,"result":"Hi"}]"#;
    for out in [one, all, &format!("noise\n{one}\n\n")] {
        assert_eq!(helper_answer(out).unwrap().text, "Hi", "{out}");
    }
}

#[test]
fn an_answer_tells_what_it_used() {
    let out = r#"{"type":"result","subtype":"success","is_error":false,"result":"Hi","total_cost_usd":0.002,
        "usage":{"input_tokens":10,"cache_creation_input_tokens":5,"cache_read_input_tokens":20,"output_tokens":7},
        "modelUsage":{"claude-haiku-5":{"outputTokens":7},"claude-other":{"outputTokens":1}}}"#
        .replace('\n', "");
    let usage = helper_answer(&out).unwrap().usage;
    assert_eq!(usage.input_tokens, 35, "cached input counts");
    assert_eq!(usage.output_tokens, 7);
    assert_eq!(usage.cost_usd, Some(0.002));
    assert_eq!(usage.model.as_deref(), Some("claude-haiku-5"));
}

#[test]
fn a_result_that_is_not_a_success_or_has_no_text_is_an_error() {
    let cases = [
        (
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"boom"}"#,
            "boom",
        ),
        (
            r#"{"type":"result","subtype":"error_max_turns","is_error":false}"#,
            "error_max_turns",
        ),
        (
            r#"{"type":"result","subtype":"success","is_error":false}"#,
            "the model gave no answer",
        ),
        (
            r#"{"type":"result","subtype":"success","is_error":false,"result":"  "}"#,
            "the model gave no answer",
        ),
    ];
    for (out, why) in cases {
        match helper_answer(out) {
            Err(HelperError::Failed { why: got, .. }) => assert_eq!(got, why, "{out}"),
            other => panic!("{out}: {other:?}"),
        }
    }
}

#[test]
fn output_with_no_result_is_no_answer() {
    for out in [
        "",
        "not json",
        r#"{"type":"assistant"}"#,
        r#"[{"type":"system"}]"#,
    ] {
        assert!(
            matches!(helper_answer(out), Err(HelperError::NoAnswer(_))),
            "{out}"
        );
    }
}
