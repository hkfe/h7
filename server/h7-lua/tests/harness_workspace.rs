//! The harness's Workspace mock behaves as h7-server's Workspace host does
//! (apis/workspace/Workspace.d.luau): Id-only stand-ins without
//! sessions:read that still open a thread, dormant threads counted,
//! Folders by Key, FindUp over the files a test declares, the untrusted
//! path, and the same nil or h7/bad_argument for bad arguments.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::TestResult;
use h7_lua::harness::{self, Options};

/// A plugin that answers "<cmd> <a> <b>" sent in a thread with log lines.
const INIT: &str = r#"
local Workspace = h7:GetService("Workspace")
local Windows = h7:GetService("Windows")
local Log = h7:GetService("Log")
local function show(v)
    return if v == nil then "nil" else tostring(v)
end
local function code(err)
    return string.match(tostring(err), "h7/[%w_]+") or tostring(err)
end
h7:GetService("Sessions").UserSent:Connect(function(_, m)
    local cmd, a, b = string.match(m.Text, "^(%S+) ?(%S*) ?(%S*)$")
    if cmd == "folders" then
        for _, f in Workspace.Folders:Get() do
            local ids = {}
            for _, s in f.Sessions do
                table.insert(ids, s.Id .. ":" .. show(s.Cwd))
            end
            Log:Info(f.Key .. " " .. f.Threads .. " " .. tostring(f.Trusted) .. " " .. table.concat(ids, ","))
        end
    elseif cmd == "open" then
        local s = Workspace:Describe(a).Sessions[1]
        Log:Info("frozen " .. tostring(table.isfrozen(s)))
        Windows:Get(1):OpenSession(s)
        Log:Info("showing " .. #Windows:Showing(s))
    elseif cmd == "findup" then
        Log:Info("findup " .. show(Workspace:FindUp(a, b)))
    elseif cmd == "describe" then
        local f = Workspace:Describe(a)
        Log:Info("describe " .. (if f then f.Key .. " " .. f.Threads else "nil"))
    elseif cmd == "inside" then
        local ok, res = pcall(function()
            return Workspace:Inside(a, b)
        end)
        Log:Info("inside " .. (if ok then tostring(res) else code(res)))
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
            "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\n\
             workspace = \"^2.0\"\nlog = \"^2.0\"\n\
             windows = {{ version = \"^2.0\", scopes = [\"drive\"], why = \"x\" }}\n{services}\n"
        ),
    )
    .unwrap();
    fs::write(root.join("src/init.luau"), INIT).unwrap();
    fs::write(root.join("tests/probe.spec.luau"), spec).unwrap();
    dir
}

fn all_pass(dir: &Path) {
    let tests: Vec<TestResult> = harness::run(dir, &Options::default()).unwrap();
    assert!(!tests.is_empty());
    let failed: Vec<_> = (tests.iter())
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}

/// The spec's helper: send "<line>" in thread s.
const SAY: &str = r#"
local function say(h, s, line)
    h:Fire("Sessions.UserSent", s, { Text = line, From = "user", Attachments = 0 })
end
"#;

#[test]
fn without_sessions_read_a_folder_lists_id_only_stand_ins_that_open() {
    let spec = format!(
        r#"{SAY}
it("gives Id-only stand-ins that Window:OpenSession takes", function()
    local h = H7Test.new()
    local s = h:Session({{ Id = "s1", Cwd = "/w/repo" }})
    local w = h:Window()
    h:Start()
    say(h, s, "folders")
    say(h, s, "open /w/repo")
    expect(h.Logs):toEqual({{
        "info: /w/repo 1 true s1:nil",
        "info: frozen true",
        "info: showing 1",
    }})
    expect(w.Actions):toEqual({{ "session s1" }})
    expect(w.Session:Get()):toBe(s)
end)
"#
    );
    all_pass(plugin("sessions = \"^2.0\"", &spec).path());
}

#[test]
fn with_sessions_read_a_folder_lists_whole_sessions() {
    let spec = format!(
        r#"{SAY}
it("gives Session handles", function()
    local h = H7Test.new()
    local s = h:Session({{ Id = "s1", Cwd = "/w/repo" }})
    h:Window()
    h:Start()
    say(h, s, "folders")
    expect(h.Logs):toEqual({{ "info: /w/repo 1 true s1:/w/repo" }})
end)
"#
    );
    let services = "sessions = { version = \"^2.0\", scopes = [\"read\"], why = \"x\" }";
    all_pass(plugin(services, &spec).path());
}

#[test]
fn folders_count_dormant_threads_sort_by_key_and_carry_trust() {
    let spec = format!(
        r#"{SAY}
it("counts dormant threads, drops ended ones, sorts by Key", function()
    local h = H7Test.new()
    local s = h:Session({{ Id = "s1", Cwd = "/w/zed" }})
    local d = h:Session({{ Id = "s2", Cwd = "/w/Alpha" }})
    d:Set("State", "dormant")
    local e = h:Session({{ Id = "s3", Cwd = "/w/gone" }})
    e:Set("State", "ended")
    h:Session({{ Id = "s4", Cwd = "/w/zed/." }})
    h.Workspace:SetTrusted("/w", false)
    h.Workspace:SetTrusted("/w/zed", true)
    h:Window()
    h:Start()
    say(h, s, "folders")
    say(h, s, "describe /w/Alpha/src")
    say(h, s, "describe /w/gone")
    say(h, s, "describe relative/path")
    expect(h.Logs):toEqual({{
        "info: /w/Alpha 1 false s2:nil",
        "info: /w/zed 2 true s1:nil,s4:nil",
        "info: describe /w/Alpha/src 0",
        "info: describe nil",
        "info: describe nil",
    }})
end)

it("keys a folder as Windows does when Os is windows", function()
    local h = H7Test.new()
    h:SetAbout({{ Os = "windows" }})
    local s = h:Session({{ Id = "s1", Cwd = "C:/Work/Repo" }})
    h:Window()
    h:Start()
    say(h, s, "folders")
    say(h, s, "inside C:\\work\\repo\\x C:/WORK/repo")
    expect(h.Logs):toEqual({{
        "info: c:\\work\\repo 1 true s1:nil",
        "info: inside true",
    }})
end)
"#
    );
    all_pass(plugin("sessions = \"^2.0\"", &spec).path());
}

#[test]
fn find_up_and_inside_check_their_arguments_as_the_host_does() {
    let spec = format!(
        r#"{SAY}
it("finds declared files and refuses bad names with nil", function()
    local h = H7Test.new()
    local s = h:Session({{ Id = "s1", Cwd = "/w/repo/src" }})
    h.Workspace:SetFile("/w/repo/.git")
    h.Workspace:SetFile("/w/repo/src/package.json")
    h.Workspace:SetFile("/outside/.git")
    h:Window()
    h:Start()
    for _, line in {{
        "findup /w/repo/src/deep .git",
        "findup /w/repo/src package.json",
        "findup /w/repo/src no-such-file",
        "findup /outside .git",
        "findup src .git",
        "findup /w/repo/src a/b",
        "findup /w/repo/src a\\b",
        "findup /w/repo/src .git:x",
        "findup /w/repo/src ..",
        "inside /w/repo/src /w/repo",
        "inside /w/repo /w/repo/src",
        "inside /w/repository /w/repo",
        "inside src /w/repo",
    }} do
        say(h, s, line)
    end
    expect(h.Logs):toEqual({{
        "info: findup /w/repo/.git",
        "info: findup /w/repo/src/package.json",
        "info: findup nil",
        "info: findup nil",
        "info: findup nil",
        "info: findup nil",
        "info: findup nil",
        "info: findup nil",
        "info: findup nil",
        "info: inside true",
        "info: inside false",
        "info: inside false",
        "info: inside h7/bad_argument",
    }})
end)
"#
    );
    all_pass(plugin("sessions = \"^2.0\"", &spec).path());
}
