//! The test harness's Model mock (`h.Model`) behaves as H7's Model host
//! does: it refuses the specs H7 refuses, with H7's codes, and lets a test
//! drive every error the contract lists and what `Model:List` gives.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::TestResult;
use h7_lua::harness::{self, Options};

fn plugin(init: &str, spec: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\n\
         model = { version = \"^2.0\", why = \"asks a model\" }\nlog = \"^2.0\"\n",
    )
    .unwrap();
    fs::write(root.join("src/init.luau"), init).unwrap();
    fs::write(root.join("tests/probe.spec.luau"), spec).unwrap();
    dir
}

fn run(dir: &Path) -> Vec<TestResult> {
    harness::run(dir, &Options::default()).unwrap()
}

fn all_pass(tests: &[TestResult]) {
    assert!(!tests.is_empty());
    let failed: Vec<_> = (tests.iter())
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}

/// Logs what each spec of `SPECS` (a Luau list of `{ name, spec }`) gets.
const ASK: &str = r#"
local Model = h7:GetService("Model")
local Log = h7:GetService("Log")
for _, case in SPECS do
    local answer, err = Model:Complete(case[2]):Await()
    if answer then
        Log:Info(case[1] .. " " .. answer.Text .. " " .. answer.Model .. " " .. tostring(answer.CostUsd))
    else
        Log:Info(case[1] .. " " .. err.code)
    end
end
"#;

#[test]
fn the_mock_refuses_what_h7_refuses_with_model_invalid() {
    let init = ASK.replace(
        "SPECS",
        r#"{
    { "blank", { Prompt = "  " } },
    { "spaced-model", { Prompt = "q", Model = "a b" } },
    { "flag-model", { Prompt = "q", Model = "--x" } },
    { "long-model", { Prompt = "q", Model = string.rep("x", 65) } },
    { "zero-tokens", { Prompt = "q", MaxTokens = 0 } },
    { "half-tokens", { Prompt = "q", MaxTokens = 1.5 } },
    { "many-tokens", { Prompt = "q", MaxTokens = 64001 } },
    { "zero-timeout", { Prompt = "q", TimeoutMs = 0 } },
    { "long-timeout", { Prompt = "q", TimeoutMs = 600001 } },
    { "codex", { Prompt = "q", Backend = "codex" } },
    { "ok", { Prompt = "q", Model = "claude-haiku-4-5[1m]", MaxTokens = 64000, TimeoutMs = 600000, Backend = "claude" } },
}"#,
    );
    let dir = plugin(
        &init,
        r#"
it("refuses a bad spec before any reply", function()
    local h = H7Test.new()
    h.Model:Reply(function(): string
        return "fine"
    end)
    h:Start()
    expect(h.Logs):toEqual({
        "info: blank h7/model_invalid",
        "info: spaced-model h7/model_invalid",
        "info: flag-model h7/model_invalid",
        "info: long-model h7/model_invalid",
        "info: zero-tokens h7/model_invalid",
        "info: half-tokens h7/model_invalid",
        "info: many-tokens h7/model_invalid",
        "info: zero-timeout h7/model_invalid",
        "info: long-timeout h7/model_invalid",
        "info: codex h7/model_invalid",
        "info: ok fine claude-haiku-4-5[1m] 0",
    })
    expect(#h.Model.Calls):toBe(11)
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn a_reply_can_fail_with_any_error_or_give_a_whole_answer() {
    let init = ASK.replace(
        "SPECS",
        r#"{
    { "timeout", { Prompt = "timeout" } },
    { "limited", { Prompt = "limited" } },
    { "bang", { Prompt = "bang" } },
    { "answer", { Prompt = "answer" } },
    { "text", { Prompt = "text" } },
}"#,
    );
    let dir = plugin(
        &init,
        r#"
it("drives the contract's errors", function()
    local h = H7Test.new()
    h.Model:Reply(function(spec: CompleteSpec): string | Answer | H7Error
        if spec.Prompt == "timeout" then
            return { code = "h7/model_timeout", message = "no answer in 60.0s" } :: any
        elseif spec.Prompt == "limited" then
            return { code = "h7/limited", message = "plan limit hit" } :: any
        elseif spec.Prompt == "bang" then
            return "!overloaded"
        elseif spec.Prompt == "answer" then
            return { Text = "whole", Model = "claude-haiku-4-5", InputTokens = 1, OutputTokens = 2 } :: any
        end
        return "plain"
    end)
    h:Start()
    expect(h.Logs):toEqual({
        "info: timeout h7/model_timeout",
        "info: limited h7/limited",
        "info: bang h7/model_failed",
        "info: answer whole claude-haiku-4-5 nil",
        "info: text plain haiku 0",
    })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn with_no_reply_set_a_call_fails_with_a_code_h7_has() {
    let init = ASK.replace("SPECS", r#"{ { "q", { Prompt = "q" } } }"#);
    let dir = plugin(
        &init,
        r#"
it("fails model_failed", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs):toEqual({ "info: q h7/model_failed" })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn set_models_drives_list() {
    let dir = plugin(
        r#"
local Model = h7:GetService("Model")
local Log = h7:GetService("Log")
local list = Model:List()
Log:Info("first " .. #list:Get())
list.Changed:Connect(function(models)
    Log:Info("now " .. #models .. " " .. models[1].Id)
end)
"#,
        r#"
it("lists what the test sets", function()
    local h = H7Test.new()
    h:Start()
    h.Model:SetModels({ { Id = "claude-haiku-4-5", Alias = "haiku", Label = "Haiku", Backend = "claude" } })
    h.Clock:Advance(1)
    expect(h.Logs):toEqual({ "info: first 0", "info: now 1 claude-haiku-4-5" })
end)
"#,
    );
    all_pass(&run(dir.path()));
}
