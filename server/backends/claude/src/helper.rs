//! Claude Code's helper calls (0.5 `h7-claude` `complete::ask`): `claude
//! -p` with `--output-format json`, no tools, no MCP servers, no hooks,
//! only the user's own settings (a folder's `.claude` settings never
//! load) and nothing saved.
//!
//! Hooks are off (`disableAllHooks`): a plugin may ask once per turn, and
//! the user's `Stop` or `SessionStart` hooks (a sound, a phone push) must
//! not fire for a call they never see.

use std::path::{Path, PathBuf};

use h7_backend_contract::Backend;
use h7_backend_runtime::LaunchSpec;
use h7_backend_runtime::helper::{HelperAnswer, HelperAsk, HelperCli, HelperError, HelperUsage};
use serde_json::Value;

use crate::ClaudeBackend;

/// Settings layered on top for every call: no hooks run.
pub const NO_HOOKS: &str = r#"{"disableAllHooks":true}"#;
/// The variable that caps the tokens the model may write. It is a hard
/// cap: past it the call fails (and is billed), and a model that thinks
/// spends it on thinking. So a call sets it to at least [`OUTPUT_FLOOR`],
/// and `max_tokens` only cuts the text.
pub const MAX_OUTPUT_TOKENS: &str = "CLAUDE_CODE_MAX_OUTPUT_TOKENS";
/// The least [`MAX_OUTPUT_TOKENS`] a call sets, whatever its `max_tokens`.
pub const OUTPUT_FLOOR: u32 = 4096;
/// The variable that caps thinking: 0, so thinking the user's settings
/// turn on cannot spend the output cap and leave no text.
pub const MAX_THINKING_TOKENS: &str = "MAX_THINKING_TOKENS";
/// The model a call that names none uses.
pub const SMALL_MODEL: &str = "haiku";

/// The arguments of a helper call; `system` is the file holding its
/// system prompt.
pub fn helper_args(ask: &HelperAsk, system: Option<&Path>) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--model",
        &ask.model,
        "--output-format",
        "json",
        "--tools",
        "",
        "--strict-mcp-config",
        "--setting-sources",
        "user",
        "--no-session-persistence",
        "--settings",
        NO_HOOKS,
    ]
    .map(String::from)
    .into();
    if let Some(system) = system {
        args.push("--system-prompt-file".into());
        args.push(system.display().to_string());
    }
    args
}

/// The answer in the CLI's output: the text of its `result` and what it
/// used. The output is one result object, or (when the user's settings
/// turn on `verbose`) an array of every message, the result last. A result
/// that is not a success, or has no text, is an error.
pub fn helper_answer(out: &str) -> Result<HelperAnswer, HelperError> {
    let no_answer = || HelperError::NoAnswer("the output holds no result".into());
    let line = out
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let value: Value = serde_json::from_str(line).map_err(|_| no_answer())?;
    let result = match value {
        Value::Array(messages) => messages
            .into_iter()
            .rev()
            .find(|m| m["type"] == "result")
            .ok_or_else(no_answer)?,
        other => other,
    };
    if result["type"] != "result" {
        return Err(no_answer());
    }
    let usage = usage(&result);
    let text = result["result"].as_str().map(|t| t.trim().to_owned());
    let subtype = result["subtype"].as_str().unwrap_or_default().to_owned();
    let failed = result["is_error"].as_bool().unwrap_or(false) || subtype != "success";
    match text {
        Some(text) if !failed && !text.is_empty() => Ok(HelperAnswer { text, usage }),
        Some(why) if failed && !why.is_empty() => Err(HelperError::Failed { why, usage }),
        _ if failed && !subtype.is_empty() => Err(HelperError::Failed {
            why: subtype,
            usage,
        }),
        _ => Err(HelperError::Failed {
            why: "the model gave no answer".into(),
            usage,
        }),
    }
}

/// The tokens of a result's `usage`, its `total_cost_usd`, and the model
/// of `modelUsage` that wrote the most.
fn usage(result: &Value) -> HelperUsage {
    let usage = &result["usage"];
    let count = |key: &str| usage[key].as_u64().unwrap_or(0);
    let model = result["modelUsage"].as_object().and_then(|models| {
        models
            .iter()
            .max_by_key(|(_, m)| m["outputTokens"].as_u64().unwrap_or(0))
            .map(|(id, _)| id.clone())
    });
    HelperUsage {
        model,
        input_tokens: count("input_tokens")
            .saturating_add(count("cache_creation_input_tokens"))
            .saturating_add(count("cache_read_input_tokens")),
        output_tokens: count("output_tokens"),
        cost_usd: result["total_cost_usd"].as_f64(),
    }
}

impl HelperCli for ClaudeBackend {
    fn small_model(&self) -> &str {
        SMALL_MODEL
    }

    fn launch(&self, ask: &HelperAsk, cwd: &Path, system: Option<&Path>) -> LaunchSpec {
        let install = self.manifest().install.as_ref();
        let program = install.map_or_else(|| PathBuf::from("claude"), |i| i.program.clone().into());
        let mut spec = LaunchSpec::new(program, cwd).with_hint(install.map(|i| i.hint.clone()));
        spec.args = helper_args(ask, system);
        spec.env.insert(
            MAX_OUTPUT_TOKENS.into(),
            Some(ask.max_tokens.max(OUTPUT_FLOOR).to_string()),
        );
        spec.env
            .insert(MAX_THINKING_TOKENS.into(), Some("0".into()));
        spec
    }

    fn answer(&self, stdout: &str) -> Result<HelperAnswer, HelperError> {
        helper_answer(stdout)
    }
}
