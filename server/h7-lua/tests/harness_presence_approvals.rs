//! The test harness's Presence and Approvals mocks refuse and answer as
//! the host does (services/presence.rs, services/approvals.rs), so a spec
//! cannot pass on behaviour H7 does not have.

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
            "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\nlog = \"^2.0\"\n{services}\n"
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

#[test]
fn presence_checks_the_activity_and_keeps_one_slot_per_plugin() {
    let n = run(
        "presence = { version = \"^2.0\", providers = [\"discord\"], why = \"x\" }",
        r#"
local Presence = h7:GetService("Presence")
local Log = h7:GetService("Log")
local function try(name, f)
    local ok, err = pcall(f)
    Log:Info(name .. " " .. (if ok then "ok" else tostring(err.code) .. " " .. tostring(err.message)))
end
local first = Presence:Connect({ Provider = "discord" })
Log:Info("status " .. first.Status:Get().State)
try("unknown field", function() first:Set({ Detail = "x" }) end)
try("not a string", function() first:Set({ Details = 3 }) end)
try("negative start", function() first:Set({ Start = -1 }) end)
try("no table", function() first:Set("x") end)
try("no provider", function() Presence:Connect({ Provider = "slack" }) end)
try("bad app id", function() Presence:Connect({ Provider = "discord", AppId = 7 }) end)
first:Set({ Details = "one", Start = 5 })
Log:Info("destroy " .. tostring(first.Destroy))
local second = Presence:Connect({ Provider = "discord" })
first:Set({ Details = "stale" })
first:Remove()
second:Set({ Details = "two" })
try("frozen", function() (second :: any).Extra = 1 end)
"#,
        r#"
it("refuses what H7 refuses and retires an older connection", function()
    local h = H7Test.new()
    h:Start()
    local logs = table.concat(h.Logs, "\n")
    expect(logs):toContain("info: status off")
    expect(logs):toContain("info: unknown field h7/bad_argument Presence: Activity has no field Detail")
    expect(logs):toContain("info: not a string h7/bad_argument Presence: Activity.Details must be a string, not a number")
    expect(logs):toContain("info: negative start h7/bad_argument Presence: Activity.Start is Unix seconds")
    expect(logs):toContain("info: no table h7/bad_argument Presence: Set takes an Activity table")
    expect(logs):toContain('info: no provider h7/bad_argument Presence:Connect: no provider "slack"')
    expect(logs):toContain("info: bad app id h7/bad_argument Presence:Connect: AppId is a string")
    expect(logs):toContain("info: destroy nil")
    expect(logs):toContain("info: frozen")
    expect(logs).never:toContain("info: frozen ok")
    -- The second connection holds the slot: the first's Set and Remove did nothing.
    expect(h.Presence.Activity):toEqual({ Details = "two" })
    expect(#h.Presence.Connects):toBe(2)
    expect(h.Presence.Sent):toEqual({ { Details = "one", Start = 5 }, { Details = "two" } })
end)
"#,
    );
    assert_eq!(n, 1);
}

#[test]
fn presence_refuses_a_provider_plugin_toml_does_not_list() {
    let n = run(
        "presence = { version = \"^2.0\", providers = [], why = \"x\" }",
        r#"
local Presence = h7:GetService("Presence")
local ok, err = pcall(function() return Presence:Connect({ Provider = "discord" }) end)
h7:GetService("Log"):Info(tostring(ok) .. " " .. err.code .. " " .. err.message)
"#,
        r#"
it("is scope_denied", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs[1]):toBe(
        "info: false h7/scope_denied probe may not show presence on discord: add it to providers under [services] presence in plugin.toml"
    )
end)
"#,
    );
    assert_eq!(n, 1);
}

#[test]
fn approvals_reads_need_observe_and_narrow_implies_it() {
    let probe = r#"
local Approvals = h7:GetService("Approvals")
local Log = h7:GetService("Log")
for _, name in { "Pending", "Requested", "Resolved" } do
    local ok, err = pcall(function() return (Approvals :: any)[name] end)
    Log:Info(name .. " " .. tostring(ok) .. " " .. (if ok then "" else tostring(err)))
end
"#;
    let spec = |expect_ok: bool| {
        format!(
            r#"
it("reads", function()
    local h = H7Test.new()
    h:Start()
    for i, name in {{ "Pending", "Requested", "Resolved" }} do
        expect(h.Logs[i]):toContain("info: " .. name .. " {expect_ok}")
    end
    if not {expect_ok} then
        expect(h.Logs[1]):toContain("h7/scope_denied: probe may not call Approvals.Pending: add observe to [services] approvals in plugin.toml")
        expect(h.Logs[2]):toContain("probe may not call Approvals signals")
    end
end)
"#
        )
    };
    for (scopes, ok) in [
        ("[]", false),
        ("[\"observe\"]", true),
        ("[\"narrow\"]", true),
    ] {
        let services =
            format!("approvals = {{ version = \"^2.0\", scopes = {scopes}, why = \"x\" }}");
        assert_eq!(run(&services, probe, &spec(ok)), 1, "{scopes}");
    }
}

#[test]
fn approve_gives_the_verdict_the_gate_takes() {
    let n = run(
        "approvals = { version = \"^2.0\", scopes = [\"narrow\"], why = \"x\" }",
        r#"
local Approvals = h7:GetService("Approvals")
Approvals:Narrow(function(req)
    local how = req.Tool.Input.how
    if how == "long" then
        return { Verdict = "deny", Reason = "  " .. string.rep("x", 600) .. "  " }
    elseif how == "blank" then
        return { Verdict = "deny", Reason = "   " }
    elseif how == "offer" then
        return { Offer = { "global", "session" } }
    elseif how == "hide" then
        return { Offer = {} }
    elseif how == "empty" then
        return {}
    elseif how == "ask" then
        return { Verdict = "ask", Reason = "ignored" }
    end
    return nil
end)
"#,
        r#"
local function ask(how, offer)
    local h = H7Test.new()
    h:Start()
    return h:Approve({ Tool = { Name = "Bash", Input = { how = how, command = "ls" } }, Offer = offer })
end
it("trims, caps and defaults a deny's reason", function()
    local v = ask("long")
    expect(v.Verdict):toBe("deny")
    expect(#v.Reason):toBe(500)
    expect(ask("blank")):toEqual({ Verdict = "deny", Reason = "no reason given" })
end)
it("keeps only the offered scopes", function()
    expect(ask("offer", { "session", "folder" })):toEqual({ Offer = { "session" } })
    expect(ask("hide")):toEqual({ Offer = {} })
end)
it("passes with no verdict and no offer", function()
    expect(ask("empty")):toBeNil()
    expect(ask("ask")):toEqual({ Verdict = "ask" })
end)
"#,
    );
    assert_eq!(n, 3);
}
