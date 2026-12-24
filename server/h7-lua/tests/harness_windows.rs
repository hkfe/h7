//! The harness's Windows mock behaves as h7-server's Windows host does
//! (apis/windows/Windows.d.luau): plugin code is held to the drive
//! scope, a real Session and NewChat's folder rule; a window's Session
//! needs sessions read; Windows.Focused follows focus and input; windows open and
//! close with their signals.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::TestResult;
use h7_lua::harness::{self, Options};

/// A plugin that answers "<cmd> <arg>" sent in a thread with log lines.
const INIT: &str = r#"
local Windows = h7:GetService("Windows")
local Log = h7:GetService("Log")
local function code(err)
    return string.match(tostring(err), "h7/[%w_]+") or tostring(err)
end
local function try(name, f)
    local ok, err = pcall(f)
    Log:Info(name .. " " .. (if ok then "ok" else code(err)))
end
local kept
h7:GetService("Input"):Command({ Name = "noop", Run = function() end })
Windows.Opened:Connect(function(w)
    Log:Info("opened " .. w.Id)
end)
Windows.Closed:Connect(function(w)
    Log:Info("closed " .. w.Id .. " " .. tostring(w.Open:Get()))
end)
h7:GetService("Sessions").UserSent:Connect(function(s, m)
    local cmd, arg = string.match(m.Text, "^(%S+) ?(.*)$")
    local w = Windows:Get(1)
    if cmd == "open" then
        try("open", function() w:OpenSession(s) end)
    elseif cmd == "copy" then
        try("copy", function() w:OpenSession({ Id = s.Id }) end)
    elseif cmd == "new" then
        try("new " .. arg, function() w:NewChat(if arg == "" then nil else arg) end)
    elseif cmd == "home" then
        try("home", function() Windows:Get(2):NewChat() end)
    elseif cmd == "session" then
        local shown = w.Session:Get()
        Log:Info("session " .. (if shown then shown.Id else "nil") .. " showing " .. #Windows:Showing(s))
    elseif cmd == "focused" then
        local f = Windows.Focused:Get()
        Log:Info("focused " .. (if f then tostring(f.Id) else "nil") .. " of " .. #Windows.All:Get())
    elseif cmd == "keep" then
        kept = w
    elseif cmd == "late" then
        try("late", function() kept:Compose("x") end)
        Log:Info("late session " .. tostring(kept.Session:Get()))
    end
end)
"#;

fn plugin(services: &str, spec: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        format!(
            "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\n{services}\n\
             input = \"^2.0\"\nlog = \"^2.0\"\n\n[commands.noop]\ndescription = \"x\"\n"
        ),
    )
    .unwrap();
    fs::write(root.join("src/init.luau"), INIT).unwrap();
    fs::write(root.join("tests/probe.spec.luau"), spec).unwrap();
    dir
}

fn all_pass(tests: &[TestResult]) {
    assert!(!tests.is_empty());
    let failed: Vec<_> = tests
        .iter()
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}

fn run(dir: &Path) -> Vec<TestResult> {
    harness::run(dir, &Options::default()).unwrap()
}

/// Spec helpers: `say(h, s, text)` fires a user message, `last(h)` is the
/// newest log line.
const HELPERS: &str = r#"
local function say(h, s, text)
    h:Fire("Sessions.UserSent", s, { Text = text, From = "user", Attachments = 0 })
end
local function last(h)
    return h.Logs[#h.Logs]
end
"#;

#[test]
fn drive_methods_need_the_drive_scope_in_plugin_code_only() {
    let spec = format!(
        "{HELPERS}{}",
        r#"
it("refuses the plugin and lets the user", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w/a" })
    local w = h:Window({ Session = s })
    h:Start()
    say(h, s, "open")
    expect(last(h)):toBe("info: open h7/scope_denied")
    expect(#w.Actions):toBe(0)
    w:OpenSession(s)
    expect(w.Actions[1]):toBe("session " .. s.Id)
end)
"#
    );
    let dir = plugin(
        "windows = \"^2.0\"\nsessions = { version = \"^2.0\", scopes = [\"read\"], why = \"x\" }",
        &spec,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn sessions_and_folders_are_checked_as_h7_checks_them() {
    let spec = format!(
        "{HELPERS}{}",
        r#"
it("checks the Session, the folder and the sessions read scope", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w/a" })
    local w = h:Window({ Session = s })
    h:Window()
    h:Start()
    -- No sessions read: the window's Session is nil, Showing still finds it.
    say(h, s, "session")
    expect(last(h)):toBe("info: session nil showing 1")
    expect(w.Session:Get()):toBe(s)
    say(h, s, "copy")
    expect(last(h)):toBe("info: copy h7/bad_argument")
    say(h, s, "open")
    expect(last(h)):toBe("info: open ok")
    say(h, s, "new /w/a")
    expect(last(h)):toBe("info: new /w/a ok")
    say(h, s, "new /w/a/sub")
    expect(last(h)):toBe("info: new /w/a/sub h7/unavailable")
    say(h, s, "new /elsewhere")
    expect(last(h)):toBe("info: new /elsewhere h7/unavailable")
    say(h, s, "new")
    expect(last(h)):toBe("info: new  ok")
    say(h, s, "home")
    expect(last(h)):toBe("info: home h7/unavailable")
    expect(w.Actions):toEqual({ "session " .. s.Id, "new /w/a", "new " })
end)
"#
    );
    let dir = plugin(
        "windows = { version = \"^2.0\", scopes = [\"drive\"], why = \"x\" }\nsessions = \"^2.0\"",
        &spec,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn windows_open_close_and_follow_input() {
    let spec = format!(
        "{HELPERS}{}",
        r#"
it("opens, closes and follows input", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w/a" })
    local w1 = h:Window({ Session = s })
    h:Start()
    local w2 = h:Window()
    expect(last(h)):toBe("info: opened 2")
    -- No input yet: the window made last.
    say(h, s, "focused")
    expect(last(h)):toBe("info: focused 2 of 2")
    w1:Command("/noop")
    say(h, s, "focused")
    expect(last(h)):toBe("info: focused 1 of 2")
    -- A window that lost the focus comes after a focused one.
    w1.Focused:Set(false)
    say(h, s, "focused")
    expect(last(h)):toBe("info: focused 2 of 2")
    w1.Focused:Set(true)
    say(h, s, "focused")
    expect(last(h)):toBe("info: focused 1 of 2")
    -- A key or command makes IdleMs 0.
    w1.IdleMs:Set(5000)
    w1:Command("/noop")
    expect(w1.IdleMs:Get()):toBe(0)
    say(h, s, "keep")
    w1:Close()
    expect(last(h)):toBe("info: closed 1 false")
    expect(w1.Open:Get()):toBe(false)
    say(h, s, "focused")
    expect(last(h)):toBe("info: focused 2 of 1")
    -- A closed window's methods do nothing; its Session is nil to the plugin.
    say(h, s, "late")
    expect(h.Logs[#h.Logs - 1]):toBe("info: late ok")
    expect(last(h)):toBe("info: late session nil")
    w1:Compose("x")
    expect(#w1.Actions):toBe(0)
    h:Fire("Windows.Closed", w2)
    expect(last(h)):toBe("info: closed 2 false")
    expect(w2.Open:Get()):toBe(false)
    say(h, s, "focused")
    expect(last(h)):toBe("info: focused nil of 0")
    -- Ids are never reused.
    expect(h:Window().Id):toBe(3)
end)
"#
    );
    let dir = plugin(
        "windows = { version = \"^2.0\", scopes = [\"drive\"], why = \"x\" }\n\
         sessions = { version = \"^2.0\", scopes = [\"read\"], why = \"x\" }",
        &spec,
    );
    all_pass(&run(dir.path()));
}
