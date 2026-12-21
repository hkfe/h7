//! The schema 3 test harness (`h7 plugin test`): the spec's three samples
//! pass on mock services, and a failing spec reports what failed.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};

use h7_lua::TestResult;
use h7_lua::harness::{self, Options};

fn sample(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/h7test")
        .join(name)
}

fn all_pass(tests: &[TestResult]) {
    let failed: Vec<_> = tests
        .iter()
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}

#[test]
fn the_autotitle_sample_passes() {
    let tests = harness::run(&sample("autotitle"), &Options::default()).unwrap();
    assert_eq!(tests.len(), 12);
    all_pass(&tests);
}

#[test]
fn the_git_sample_passes() {
    let tests = harness::run(&sample("git"), &Options::default()).unwrap();
    assert_eq!(tests.len(), 9);
    all_pass(&tests);
}

#[test]
fn the_agents_cards_sample_passes() {
    let tests = harness::run(&sample("agents-cards"), &Options::default()).unwrap();
    assert_eq!(tests.len(), 6);
    all_pass(&tests);
}

#[test]
fn samples_are_schema_3() {
    assert!(harness::is_v2(&sample("git")));
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("init.luau"), "").unwrap();
    assert!(!harness::is_v2(dir.path()));
}

/// A plugin folder with one service and one spec.
fn plugin(services: &str, init: &str, spec: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        format!(
            "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\n{services}\n\n\
             [settings.greeting]\ntype = \"string\"\ndefault = \"hi\"\n\n\
             [storage.stores.seen]\nscope = \"thread\"\nversion = 2\nrecord = true\n\n\
             [errors.empty]\nlevel = \"info\"\nmessage = \"nothing for {{who}}\"\n"
        ),
    )
    .unwrap();
    fs::write(root.join("src/init.luau"), init).unwrap();
    fs::write(root.join("tests/probe.spec.luau"), spec).unwrap();
    dir
}

fn run(dir: &Path) -> Vec<TestResult> {
    harness::run(dir, &Options::default()).unwrap()
}

#[test]
fn failures_name_the_case_and_the_reason() {
    let dir = plugin(
        "tasks = \"^2.0\"",
        "",
        r#"
describe("math", function()
    it("adds", function() expect(1 + 1):toBe(2) end)
    it("is wrong", function() expect(1 + 1):toBe(3) end)
    it("is not", function() expect("abc").never:toContain("b") end)
    it("throws", function() expect(function() error("boom") end):toThrow() end)
    it("deep", function() expect({ a = { 1, 2 } }):toEqual({ a = { 1, 2 } }) end)
end)
"#,
    );
    let tests = run(dir.path());
    let got: Vec<_> = tests.iter().map(|t| (t.name.as_str(), t.ok)).collect();
    assert_eq!(
        got,
        [
            ("probe.spec.luau > math > adds", true),
            ("probe.spec.luau > math > is wrong", false),
            ("probe.spec.luau > math > is not", false),
            ("probe.spec.luau > math > throws", true),
            ("probe.spec.luau > math > deep", true),
        ]
    );
    let wrong = tests[1].message.as_deref().unwrap();
    assert!(wrong.contains("expected 3, got 2"), "{wrong}");
    assert!(wrong.contains("probe.spec.luau:4"), "{wrong}");
}

#[test]
fn undeclared_services_are_refused() {
    let dir = plugin(
        "tasks = \"^2.0\"",
        "local Model = h7:GetService(\"Model\")\n",
        r#"
it("refuses Model", function()
    local h = H7Test.new()
    expect(function() h:Start() end):toThrow("h7/service_undeclared")
end)
it("gives Tasks", function()
    expect(h7:GetService("Tasks")).never:toBeNil()
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn settings_stores_problems_and_restart() {
    let dir = plugin(
        "settings = \"^2.0\"\nstorage = \"^2.0\"\nsessions = \"^2.0\"\nlog = \"^2.0\"\ntasks = \"^2.0\"",
        r#"
local Settings = h7:GetService("Settings")
local Storage = h7:GetService("Storage")
local Sessions = h7:GetService("Sessions")
local Log = h7:GetService("Log")
local Tasks = h7:GetService("Tasks")
local seen = Storage:GetRecord("seen")
Storage:Migrate("seen", 1, function(old) return { n = old.count } end)
Sessions.UserSent:Connect(function(s, m)
    Tasks:Sleep(1000):Await()
    seen:Update(s, function(old) return { n = (old and old.n or 0) + 1, said = Settings:String("greeting"):Get() } end)
    if m.Text == "" then Log:Problem("empty", { who = s.Id }) end
end)
"#,
        r#"
it("sleeps on the fake clock", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w", ChatId = "c1" })
    h:SetSetting("greeting", "yo")
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "", From = "user", Attachments = 0 })
    expect(h:Store("seen")["c1"]):toBeNil()
    h.Clock:Advance(1000)
    expect(h:Store("seen")["c1"]):toEqual({ n = 1, said = "yo" })
    expect(h.Problems[1]):toBe("probe/empty: nothing for " .. s.Id)
    h:Restart()
    h:Fire("Sessions.UserSent", s, { Text = "x", From = "user", Attachments = 0 })
    h.Clock:Advance(1000)
    expect(h:Store("seen")["c1"].n):toBe(2)
end)
it("refuses unknown signals and settings", function()
    local h = H7Test.new()
    h:Start()
    expect(function() h:Fire("Sessions.Nope") end):toThrow()
    expect(function() h:SetSetting("nope", 1) end):toThrow()
end)
it("migrates old store contents", function()
    local h = H7Test.new()
    h:SetStore("seen", 1, { c1 = { count = 4 } })
    h:Start()
    expect(h:Store("seen")["c1"]):toEqual({ n = 4 })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn snapshots_are_written_with_update_and_compared_after() {
    let spec = r#"
it("draws", function()
    expect("line one\nline two"):toMatchSnapshot("drawing")
end)
"#;
    let dir = plugin("tasks = \"^2.0\"", "", spec);
    let tests = run(dir.path());
    assert!(!tests[0].ok);
    assert!(
        tests[0].message.as_deref().unwrap().contains("--update"),
        "{:?}",
        tests[0].message
    );
    let update = Options {
        update: true,
        ..Options::default()
    };
    all_pass(&harness::run(dir.path(), &update).unwrap());
    let file = dir.path().join("tests/snapshots/probe.drawing.txt");
    assert_eq!(fs::read_to_string(&file).unwrap(), "line one\nline two\n");
    all_pass(&run(dir.path()));
    fs::write(&file, "line one\r\nline 2\r\n").unwrap();
    let tests = run(dir.path());
    assert!(!tests[0].ok);
    assert!(tests[0].message.as_deref().unwrap().contains("line 2"));
}

#[test]
fn a_pattern_picks_cases() {
    let dir = plugin(
        "tasks = \"^2.0\"",
        "",
        r#"
it("alpha", function() end)
it("beta", function() error("not run") end)
"#,
    );
    let only = Options {
        filter: Some("alp".into()),
        ..Options::default()
    };
    let tests = harness::run(dir.path(), &only).unwrap();
    assert_eq!(tests.len(), 1);
    assert!(tests[0].ok);
}

#[test]
fn an_endless_loop_fails_its_case() {
    let dir = plugin(
        "tasks = \"^2.0\"",
        "",
        r#"
it("spins", function() while true do end end)
it("still runs", function() end)
"#,
    );
    let only = Options {
        case_ms: 200,
        ..Options::default()
    };
    let tests = harness::run(dir.path(), &only).unwrap();
    assert!(!tests[0].ok);
    assert!(tests[0].message.as_deref().unwrap().contains("time limit"));
    assert!(tests[1].ok);
}

#[test]
fn modules_stay_inside_the_plugin() {
    let dir = plugin(
        "tasks = \"^2.0\"",
        "",
        r#"
it("refuses ../..", function()
    expect(function() require("../../etc/passwd") end):toThrow()
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn windows_draw_bars_rows_and_keys_as_text() {
    let dir = plugin(
        "ui = \"^2.0\"\ninput = \"^2.0\"",
        r#"
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
UI:Segment({ Id = "a", Bar = "top", Order = 2, Render = function() return UI.Text({ Text = "second" }) end })
UI:Segment({ Id = "b", Bar = "top", Order = 1, Render = function() return UI.Text({ Text = "first" }) end })
UI:Decorate({
    Id = "box",
    Rows = "tool",
    Place = "replace",
    Render = function(scope, row)
        return UI.Box({
            Border = "round",
            Title = row.Tool.Verb,
            Right = "r",
            Footer = "f",
            Children = { UI.Row({ Gap = 1, Children = { UI.Text({ Text = "x" }), UI.Progress({ Width = 4, Progress = 0.5 }) } }) },
        })
    end,
})
Input:Map({ Action = "hello", Keys = "<leader>h", Desc = "say hello", Run = function(inv)
    UI:Toast(inv.Window, "hello " .. inv.Session.Id)
end })
"#,
        r#"
it("draws", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    local win = h:Window({ Columns = 20, Session = s })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "hi", From = "user", Attachments = 0 })
    h:Fire("Sessions.ToolCalled", s, { Id = "t1", Name = "Bash", Kind = "run", Verb = "Run", Target = "ls", Input = {} })
    expect(win:Bar("top")):toBe("first  second")
    expect(win:Transcript()):toBe(table.concat({
        "› hi",
        "╭─ Run ──────── r ─╮",
        "│ x ▰▰▱▱           │",
        "╰────────────── f ─╯",
    }, "\n"))
    win:Press("ctrl+space h")
    expect(win.Toasts):toEqual({ "hello " .. s.Id })
    expect(function() win:Press("q") end):toThrow("nothing handles q")
end)
it("shows newlines in messages", function()
    expect(function() expect("a\nb"):toBe("a") end):toThrow('got "a\\nb"')
end)
"#,
    );
    all_pass(&run(dir.path()));
}
