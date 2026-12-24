//! The test harness's UI mock refuses what the real host refuses
//! (plugins_v2/views.rs, rows.rs), with its messages, and hands a
//! decoration the row H7 hands it: Tool, Result and Thinking only with
//! sessions read. The refusals are qa/fixtures/ui-refusals.json, which
//! h7-server's views.rs tests run on the real UI table.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::harness::{self, Options};

fn run(services: &str, init: &str, spec: &str) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let root: &Path = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        format!(
            "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\nlog = \"^2.0\"\nui = \"^2.0\"\n{services}\n"
        ),
    )
    .unwrap();
    fs::write(root.join("src/init.luau"), init).unwrap();
    fs::write(root.join("tests/probe.spec.luau"), spec).unwrap();
    let tests = harness::run(root, &Options::default()).unwrap();
    let failed: Vec<_> = (tests.iter())
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
    tests.len()
}

/// A Luau long string holding `text`.
fn long(text: &str) -> String {
    format!("[==[{text}]==]")
}

#[test]
fn the_ui_mock_refuses_what_the_shared_cases_list() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../qa/fixtures/ui-refusals.json");
    let cases: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let cases = cases["cases"].as_array().unwrap();
    let mut init = String::from(
        r#"
local UI = h7:GetService("UI")
local Log = h7:GetService("Log")
local S = { Id = "s1" }
local function said(err)
    if type(err) == "table" then
        return tostring(err.code) .. ": " .. tostring(err.message)
    end
    return (string.gsub(tostring(err), "^[^\n]-:%d+: ", ""))
end
local function try(f)
    local ok, err = pcall(f)
    Log:Info(if ok then "taken" else said(err))
end
"#,
    );
    let mut spec = String::from(
        "it(\"refuses as H7 does\", function()\n    local h = H7Test.new()\n    h:Session({ Cwd = \"/w\" })\n    h:Start()\n",
    );
    for (i, case) in cases.iter().enumerate() {
        let code = case["code"].as_str().unwrap();
        init.push_str(&format!("try(function() {code} end)\n"));
        let want = case["error"].as_str().unwrap_or("taken");
        spec.push_str(&format!(
            "    expect(h.Logs[{}]):toBe({})\n",
            i + 1,
            long(&format!("info: {want}"))
        ));
    }
    spec.push_str(&format!(
        "    expect(#h.Logs):toBe({})\nend)\n",
        cases.len()
    ));
    assert_eq!(run("sessions = \"^2.0\"", &init, &spec), 1);
}

#[test]
fn a_decoration_sees_tool_result_and_thinking_only_with_sessions_read() {
    let init = r#"
local UI = h7:GetService("UI")
local Log = h7:GetService("Log")
UI:Decorate({
    Id = "seen",
    Rows = { "tool", "thinking", "user" },
    Place = "below",
    Render = function(_scope, row, _win)
        Log:Info(string.format(
            "%s %s tool=%s result=%s thinking=%s live=%s session=%s/%s agent=%s",
            row.Kind,
            row.Id,
            tostring(row.Tool and row.Tool.Name),
            tostring(row.Result ~= nil),
            tostring(row.Thinking and row.Thinking.Id),
            tostring(row.Live:Get()),
            tostring(row.Session.Id),
            tostring(row.Session.Cwd),
            tostring(row.AgentId)
        ))
        Log:Info("text " .. tostring((row :: any).Text) .. " spec " .. tostring((row :: any)._spec))
        return nil
    end,
})
"#;
    let spec = |reads: bool| {
        let tool = if reads { "Bash" } else { "nil" };
        let result = if reads { "true" } else { "false" };
        let thought = if reads { "k1" } else { "nil" };
        let cwd = if reads { "/w" } else { "nil" };
        format!(
            r#"
it("sees the row", function()
    local h = H7Test.new()
    local s = h:Session({{ Cwd = "/w" }})
    local win = h:Window({{ Session = s }})
    h:Start()
    h:Fire("Sessions.UserSent", s, {{ Id = "u1", Text = "hi", From = "user", Attachments = 0 }})
    h:Fire("Sessions.ToolCalled", s, {{ Id = "t1", Name = "Bash", Kind = "run", Verb = "Run", Target = "ls", Input = {{}} }})
    h:Fire("Sessions.ThinkingFinished", s, {{ Id = "k1", Text = "hmm" }})
    win:Transcript()
    local logs = table.concat(h.Logs, "\n")
    expect(logs):toContain("info: user u1 tool=nil result=false thinking=nil live=false session=" .. s.Id .. "/{cwd} agent=nil")
    expect(logs):toContain("info: tool t1 tool={tool} result={result} thinking=nil live=true session=" .. s.Id .. "/{cwd} agent=nil")
    expect(logs):toContain("info: thinking k1 tool=nil result=false thinking={thought} live=false session=" .. s.Id .. "/{cwd} agent=nil")
    expect(logs):toContain("info: text nil spec nil")
    expect(logs).never:toContain("text hi")
end)
"#
        )
    };
    assert_eq!(run("sessions = \"^2.0\"", init, &spec(false)), 1);
    assert_eq!(
        run(
            "sessions = { version = \"^2.0\", scopes = [\"read\"] }",
            init,
            &spec(true)
        ),
        1
    );
}
