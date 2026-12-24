//! The test harness guards scoped signals as the server does:
//! `Backends.Hook` needs `hooks` in plugin.toml, else reading it raises
//! `h7/scope_denied`; with it, `h:Fire("Backends.Hook", ...)` reaches the
//! plugin.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::TestResult;
use h7_lua::harness::{self, Options};

/// A plugin folder declaring `backends` as `decl`, with `init` and `spec`.
fn plugin(decl: &str, init: &str, spec: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        format!(
            "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\n\
             log = \"^2.0\"\nbackends = {decl}\n"
        ),
    )
    .unwrap();
    fs::write(root.join("src/init.luau"), init).unwrap();
    fs::write(root.join("tests/probe.spec.luau"), spec).unwrap();
    dir
}

fn all_pass(tests: &[TestResult]) {
    assert!(!tests.is_empty());
    let failed: Vec<_> = (tests.iter())
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}

const INIT: &str = r#"
local Log = h7:GetService("Log")
local Backends = h7:GetService("Backends")
local ok, err = pcall(function()
    Backends.Hook:Connect(function(session, hook)
        Log:Info(session.Id .. " " .. hook.Name .. " " .. hook.Payload.tool_name)
    end)
end)
if not ok then
    Log:Info(tostring(err))
end
"#;

#[test]
fn backends_hook_without_the_hooks_scope_is_refused() {
    let dir = plugin(
        "\"^2.0\"",
        INIT,
        r#"
it("refuses Backends.Hook", function()
    local h = H7Test.new()
    h:Start()
    expect(#h.Logs):toBe(1)
    expect(h.Logs[1]):toContain("h7/scope_denied")
    expect(h.Logs[1]):toContain("add hooks to [services] backends")
end)
"#,
    );
    all_pass(&harness::run(dir.path(), &Options::default()).unwrap());
}

#[test]
fn backends_hook_with_the_hooks_scope_fires() {
    let dir = plugin(
        "{ version = \"^2.0\", scopes = [\"hooks\"] }",
        INIT,
        r#"
it("hears a hook", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Backends.Hook", s, { Name = "PreToolUse", Payload = { tool_name = "Bash" } })
    expect(h.Logs):toEqual({ "info: " .. s.Id .. " PreToolUse Bash" })
end)
"#,
    );
    all_pass(&harness::run(dir.path(), &Options::default()).unwrap());
}
