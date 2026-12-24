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
fn the_clipboard_sample_passes() {
    let tests = harness::run(&sample("clipboard"), &Options::default()).unwrap();
    assert_eq!(tests.len(), 7);
    all_pass(&tests);
}

#[test]
fn clipboard_read_needs_the_read_scope() {
    // As Grant::require says it in H7; Copy needs no scope.
    let dir = plugin(
        "clipboard = \"^2.0\"\ninput = \"^2.0\"\nlog = \"^2.0\"\n\n[commands.paste]\ndescription = \"x\"",
        r#"
local Clipboard = h7:GetService("Clipboard")
local Log = h7:GetService("Log")
h7:GetService("Input"):Command({
    Name = "paste",
    Run = function(inv)
        local ok, err = pcall(function()
            return Clipboard:Read(inv.Window)
        end)
        Log:Info(tostring(ok) .. " " .. tostring(err))
        Clipboard:Copy("text", inv.Window):Then(function(copied)
            Log:Info("copied " .. tostring(copied))
        end)
    end,
})
"#,
        r#"
it("refuses a read without the scope", function()
    local h = H7Test.new()
    local w = h:Window()
    h.Clipboard:Set("text")
    h:Start()
    w:Command("/paste")
    expect(h.Logs[1]):toMatch("^info: false .*h7/scope_denied: probe needs the read scope of Clipboard: add it to %[services%] clipboard in plugin.toml$")
    expect(h.Logs[2]):toBe("info: copied true")
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn worktrees_may_also_go_in_data_and_the_dir_setting() {
    // Git.d.luau's other roots: the plugin's $data, and the folder its
    // dir setting names (relative to the main repository), never one
    // holding the user's home.
    let dir = plugin(
        "agents = { version = \"^2.0\", scopes = [\"start\"], why = \"x\" }\n\
         git = { version = \"^2.0\", scopes = [\"write\"], why = \"x\" }\n\
         log = \"^2.0\"\nsettings = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Agents = h7:GetService("Agents")
local Git = h7:GetService("Git")
local Log = h7:GetService("Log")
local function try(name, f)
    local _, err = f:Await()
    Log:Info(name .. " " .. (if err then err.code else "ok"))
end
-- "<case> <branch> <path>": add the worktree, then start a thread in it.
h7:GetService("Sessions").UserSent:Connect(function(_, m)
    local name, branch, path = string.match(m.Text, "^(%S+) (%S+) (%S+)$")
    try("add " .. name, Git:AddWorktree("/w/repo", branch, path))
    try("start " .. name, Agents:Start({ Cwd = path, Prompt = "p", Name = "n" }))
end)
"#,
        r#"
it("allows $data and the dir setting", function()
    local h = H7Test.new()
    h.Git:SetWorktrees("/w/repo", {
        { Path = "/w/repo", Branch = "main", Head = "a", Main = true, Locked = false, Prunable = false },
    })
    local s = h:Session({ Cwd = "/w/repo" })
    h:Start()
    local function go(name, branch, path)
        h:Fire("Sessions.UserSent", s, { Text = name .. " " .. branch .. " " .. path, From = "user", Attachments = 0 })
    end
    go("data", "a", "/home/tester/.h7/plugin-data/probe/files/a")
    go("other-data", "b", "/home/tester/.h7/plugin-data/other/files/b")
    go("unset-dir", "c", "/trees/c")
    h:SetSetting("dir", "/trees")
    go("dir", "c", "/trees/c")
    h:SetSetting("dir", "../wt")
    go("relative-dir", "d", "/w/wt/repo/d")
    h:SetSetting("dir", "/home")
    go("home", "e", "/home/e")
    expect(h.Logs):toEqual({
        "info: add data ok",
        "info: start data ok",
        "info: add other-data h7/git_denied",
        "info: start other-data h7/agents_denied",
        "info: add unset-dir h7/git_denied",
        "info: start unset-dir h7/agents_denied",
        "info: add dir ok",
        "info: start dir ok",
        "info: add relative-dir ok",
        "info: start relative-dir ok",
        "info: add home h7/git_denied",
        "info: start home h7/agents_denied",
    })
end)
"#,
    );
    let toml = dir.path().join("plugin.toml");
    let mut manifest = fs::read_to_string(&toml).unwrap();
    manifest.push_str("\n[settings.dir]\ntype = \"string\"\ndefault = \"\"\n");
    fs::write(&toml, manifest).unwrap();
    all_pass(&run(dir.path()));
}

#[test]
fn the_agents_cards_sample_passes() {
    let tests = harness::run(&sample("agents-cards"), &Options::default()).unwrap();
    assert_eq!(tests.len(), 6);
    all_pass(&tests);
}

/// discord and notifications, ported to v2 (plan M8.3), pass their own
/// specs here too, so a harness change that breaks them fails in this crate.
#[test]
fn discord_and_notifications_pass() {
    // Named in full, so CI's change plan sees that this test reads them.
    for folder in ["../../plugins/discord", "../../plugins/notifications"] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
        assert!(harness::is_v2(&dir), "{folder}");
        let tests = harness::run(&dir, &Options::default()).unwrap();
        assert!(!tests.is_empty(), "{folder}");
        all_pass(&tests);
    }
}

/// The defaults ported to v2 (plan M8) pass their own specs here too, so a
/// harness change that breaks them fails in this crate.
#[test]
fn the_ported_defaults_pass() {
    for name in ["agents", "status", "working", "saver"] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins")
            .join(name);
        assert!(harness::is_v2(&dir), "{name}");
        let tests = harness::run(&dir, &Options::default()).unwrap();
        assert!(!tests.is_empty(), "{name}");
        all_pass(&tests);
    }
}

/// manager, ported to v2 (M8.5a to M8.5c, shipped from `plugins/`),
/// passes its own specs here too, so a harness change that breaks it
/// fails in this crate.
#[test]
fn manager_passes() {
    // Named in full, so CI's change plan sees that this test reads it.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/manager");
    assert!(harness::is_v2(&dir));
    let tests = harness::run(&dir, &Options::default()).unwrap();
    assert_eq!(tests.len(), 117);
    all_pass(&tests);
}

/// dispatch, ported to v2 (plan M8.4), passes its own specs here too, so a
/// harness change that breaks it fails in this crate.
#[test]
fn dispatch_passes() {
    // Named in full, so CI's change plan sees that this test reads it.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/dispatch");
    assert!(harness::is_v2(&dir));
    let tests = harness::run(&dir, &Options::default()).unwrap();
    // 44 cases, and world.spec.luau's one in itself and the three specs
    // that require it.
    assert_eq!(tests.len(), 48);
    all_pass(&tests);
}

/// backend, ported to v2, passes its own specs here too, so a harness
/// change that breaks it fails in this crate.
#[test]
fn backend_passes() {
    // Named in full, so CI's change plan sees that this test reads it.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/backend");
    assert!(harness::is_v2(&dir));
    let tests = harness::run(&dir, &Options::default()).unwrap();
    assert_eq!(tests.len(), 12);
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
fn a_timed_out_case_leaves_no_failure_for_the_next() {
    let dir = plugin(
        "tasks = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Tasks = h7:GetService("Tasks")
local Sessions = h7:GetService("Sessions")
Sessions.UserSent:Connect(function(_, m)
    if m.Text == "spin" then
        while true do end
    end
    Tasks:Spawn(function() error("lost") end)
end)
"#,
        r#"
it("spins", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "x", From = "user", Attachments = 0 })
    h:Fire("Sessions.UserSent", s, { Text = "spin", From = "user", Attachments = 0 })
end)
it("starts clean", function()
    local h = H7Test.new()
    h:Start()
end)
"#,
    );
    let only = Options {
        case_ms: 200,
        ..Options::default()
    };
    let tests = harness::run(dir.path(), &only).unwrap();
    let got: Vec<_> = tests.iter().map(|t| t.ok).collect();
    assert_eq!(got, [false, true], "{tests:?}");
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
    append_manifest(
        dir.path(),
        "[keys.hello]\nkeys = \"<leader>h\"\ndescription = \"say hello\"\n",
    );
    all_pass(&run(dir.path()));
}

fn append_manifest(dir: &Path, text: &str) {
    let path = dir.join("plugin.toml");
    let old = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{old}\n{text}")).unwrap();
}

#[test]
fn the_run_limit_cuts_a_case_and_skips_the_rest() {
    let dir = plugin(
        "tasks = \"^2.0\"",
        "",
        r#"
it("spins", function() while true do end end)
it("after", function() end)
"#,
    );
    fs::write(
        dir.path().join("tests/z.spec.luau"),
        "it(\"later\", function() end)\n",
    )
    .unwrap();
    let short = Options {
        run_ms: 300,
        ..Options::default()
    };
    let started = std::time::Instant::now();
    let tests = harness::run(dir.path(), &short).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    let got: Vec<_> = tests.iter().map(|t| (t.name.as_str(), t.ok)).collect();
    assert_eq!(
        got,
        [
            ("probe.spec.luau > spins", false),
            ("probe.spec.luau > after", false),
            ("z.spec.luau", false),
        ]
    );
    let message = |i: usize| tests[i].message.as_deref().unwrap();
    assert!(
        message(0).contains("the run exceeded its time limit"),
        "{}",
        message(0)
    );
    assert_eq!(message(1), "not run: the run exceeded 0.3 s");
    assert_eq!(message(2), "not run: the run exceeded 0.3 s");
}

#[test]
fn stores_narrow_by_scope_and_check_their_schema() {
    let dir = plugin(
        "storage = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
local Log = h7:GetService("Log")
local notes = Storage:GetStore("notes")
local ok, err = pcall(function() return notes:Get("a") end)
Log:Info(tostring(ok) .. " " .. tostring(err))
local mine = notes:For("c1")
local set = mine:Set("a", { text = "hi", tags = { "x" } })
local bad, why = mine:Set("b", { text = 1, tags = {} })
local extra = mine:Set("c", { text = "t", tags = {}, nope = true })
local list = mine:Set("d", { text = "t", tags = { 1 } })
Log:Info(table.concat({ tostring(set), tostring(bad), why.code, tostring(extra), tostring(list) }, " "))
Log:Info(table.concat(mine:Keys(), ","))
local glob = Storage:GetStore("glob")
glob:Set("k", 5)
Log:Info(tostring((pcall(function() return glob:For("c1") end))))
"#,
        r#"
it("narrows, scopes and checks", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs[1]):toContain("false")
    expect(h.Logs[1]):toContain("h7/bad_argument")
    expect(h.Logs[2]):toBe("info: true false h7/store_schema false false")
    expect(h.Logs[3]):toBe("info: a")
    expect(h.Logs[4]):toBe("info: false")
    expect(h:Store("notes")):toEqual({ c1 = { a = { text = "hi", tags = { "x" } } } })
    expect(h:Store("glob")):toEqual({ k = 5 })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.notes]\nscope = \"thread\"\nversion = 1\n\
         schema = { text = \"string\", tags = \"string[]\", n = \"number?\" }\n\n\
         [storage.stores.glob]\nscope = \"global\"\nversion = 1\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn a_failed_spawn_fails_the_test_once_and_only_if_unhandled() {
    let dir = plugin(
        "tasks = \"^2.0\"\nlog = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Tasks = h7:GetService("Tasks")
local Log = h7:GetService("Log")
local Sessions = h7:GetService("Sessions")
Tasks:Spawn(function()
    local _, err = Tasks:Spawn(function() error("bad") end):Await()
    Log:Info("handled " .. err.code)
end)
Sessions.UserSent:Connect(function(_, m)
    local f = Tasks:Spawn(function() error("lost") end)
    if m.Text == "later" then
        Tasks:Delay(10, function()
            local _, e = f:Await()
            Log:Info("later " .. e.code)
        end)
    end
end)
"#,
        r#"
it("passes when the plugin handles it", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs):toEqual({ "info: handled h7/task_failed" })
end)
it("fails when nothing does", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "x", From = "user", Attachments = 0 })
end)
it("passes when a timer awaits it later", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "later", From = "user", Attachments = 0 })
    h.Clock:Advance(10)
    expect(h.Logs[2]):toBe("info: later h7/task_failed")
end)
it("starts clean after a failed case", function()
    local h = H7Test.new()
    h:Start()
end)
"#,
    );
    let tests = run(dir.path());
    let got: Vec<_> = tests.iter().map(|t| t.ok).collect();
    assert_eq!(got, [true, false, true, true], "{tests:?}");
    let message = tests[1].message.as_deref().unwrap();
    assert!(message.contains("h7/task_failed"), "{message}");
}

#[test]
fn tasks_keep_h7s_limits_and_errors() {
    let dir = plugin(
        "tasks = \"^2.0\"\nlog = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Tasks = h7:GetService("Tasks")
local Log = h7:GetService("Log")
local Sessions = h7:GetService("Sessions")
local function code(e) return string.match(tostring(e), "h7/[%w_]+") or tostring(e) end
-- H7 runs init.luau as the file loads, not as a task.
local ok, err = pcall(function() return Tasks:Sleep(10):Await() end)
Log:Info("load " .. tostring(ok) .. " " .. code(err))
local cases = {}
function cases.own()
    local ok2, e2 = pcall(function()
        coroutine.wrap(function() Tasks:Sleep(10):Await() end)()
    end)
    Log:Info("own " .. tostring(ok2) .. " " .. code(e2))
end
function cases.wall()
    local f = Tasks:Spawn(function() Tasks:Sleep(120000):Await(); Log:Info("slept") end)
    f:Then(function(_, e) Log:Info("wall " .. e.code) end)
end
function cases.limits()
    for _ = 1, 32 do Tasks:Spawn(function() Tasks:Sleep(10):Await() end) end
    local ok3, e3 = pcall(function() Tasks:Spawn(function() end) end)
    Log:Info("spawn33 " .. tostring(ok3) .. " " .. code(e3))
    local ok4, e4 = pcall(function() for _ = 1, 65 do Tasks:Delay(10, function() end) end end)
    Log:Info("delay65 " .. tostring(ok4) .. " " .. code(e4))
end
function cases.parity()
    local f = Tasks:Spawn(function() Log:Info("cancelled spawn ran") end)
    f:Cancel()
    local _, ce = f:Await()
    Log:Info("cancel " .. ce.code)
    local g = Tasks:Spawn(function() coroutine.yield() end)
    g:Then(function(_, e) Log:Info("yield " .. e.code) end)
    local t = Tasks:Every(100, function() end)
    Log:Info("every " .. tostring(t:Next() - Tasks:Now()))
    t:Remove()
    Tasks:Delay(-5, function() Log:Info("delayneg ran") end)
    local c = Tasks:Spawn(function() error("probe/broken: no disk", 0) end)
    c:Then(function(_, e) Log:Info("string " .. e.code .. " " .. e.message) end)
end
Sessions.UserSent:Connect(function(_, m) cases[m.Text]() end)
"#,
        r#"
local function run(text, advance)
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = text, From = "user", Attachments = 0 })
    h.Clock:Advance(advance or 0)
    return table.concat(h.Logs, "\n")
end
it("refuses Await while the file loads and in a coroutine of the plugin's own", function()
    local logs = run("own")
    expect(logs):toContain("info: load false h7/not_async")
    expect(logs):toContain("info: own false h7/not_async")
end)
it("drops a task past its 60 s wall cap", function()
    local logs = run("wall", 120000)
    expect(logs):toContain("info: wall h7/deadline_exceeded")
    expect(string.find(logs, "slept", 1, true)):toBe(nil)
end)
it("caps spawned tasks and timers", function()
    local logs = run("limits", 100)
    expect(logs):toContain("info: spawn33 false h7/too_many")
    expect(logs):toContain("info: delay65 false h7/too_many")
end)
it("cancels, clamps and keeps codes as H7 does", function()
    local logs = run("parity")
    expect(string.find(logs, "cancelled spawn ran", 1, true)):toBe(nil)
    expect(logs):toContain("info: cancel h7/cancelled")
    expect(logs):toContain("info: yield h7/not_async")
    expect(logs):toContain("info: every 250")
    expect(logs):toContain("info: delayneg ran")
    expect(logs):toContain("info: string probe/broken no disk")
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn stores_refuse_the_wrong_getter() {
    let dir = plugin(
        "storage = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
local Log = h7:GetService("Log")
local _, a = pcall(function() return Storage:GetStore("seen") end)
local _, b = pcall(function() return Storage:GetRecord("notes") end)
Log:Info(tostring(a))
Log:Info(tostring(b))
"#,
        r#"
it("refuses both ways", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs[1]):toContain("h7/bad_argument: store seen is a record store")
    expect(h.Logs[2]):toContain("h7/bad_argument: store notes is not a record store")
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.notes]\nscope = \"thread\"\nversion = 1\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn migrations_run_in_version_order_whatever_the_call_order() {
    let dir = plugin(
        "storage = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
Storage:Migrate("steps", 2, function(old) return { n = old.n * 10 } end)
Storage:Migrate("steps", 1, function(old) return { n = old.count + 1 } end)
"#,
        r#"
it("chains 1 then 2", function()
    local h = H7Test.new()
    h:SetStore("steps", 1, { a = { count = 4 } })
    h:Start()
    expect(h:Store("steps")):toEqual({ a = { n = 50 } })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.steps]\nscope = \"global\"\nversion = 3\nschema = { n = \"number\" }\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn set_setting_fires_the_value_changed() {
    let dir = plugin(
        "settings = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Settings = h7:GetService("Settings")
local Log = h7:GetService("Log")
Settings:String("tone").Changed:Connect(function(v) Log:Info("now " .. v) end)
Settings:For("/w"):String("tone").Changed:Connect(function(v) Log:Info("w " .. v) end)
"#,
        r#"
it("fires on each change", function()
    local h = H7Test.new()
    h:Session({ Cwd = "/w" })
    h:Start()
    h:SetSetting("tone", "yo")
    expect(h.Logs):toEqual({ "info: now yo", "info: w yo" })
    h:SetSetting("tone", "hey", "/w")
    expect(h.Logs):toEqual({ "info: now yo", "info: w yo", "info: w hey" })
    h:SetSetting("tone", "yo")
    expect(#h.Logs):toBe(3)
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[settings.tone]\ntype = \"string\"\ndefault = \"hi\"\nfolder = true\n",
    );
    all_pass(&run(dir.path()));
}

/// The Settings mock refuses and reads as H7 does (h7-server
/// services/settings.rs read): the getter of the type, never a secret,
/// Maybe for an optional setting with no default, "" as unset for
/// MaybeString; SetSetting checks the value; a folder's value applies only
/// to a folder = true key, in $workspace, by the repository's root.
#[test]
fn the_settings_mock_reads_as_h7_does() {
    let dir = plugin(
        "settings = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Settings = h7:GetService("Settings")
local Log = h7:GetService("Log")
local function try(name, f)
    local ok, err = pcall(f)
    Log:Info(name .. " " .. (if ok then "ok" else tostring(err)))
end
try("bool on text", function() Settings:Bool("greeting") end)
try("secret", function() Settings:MaybeString("tok") end)
try("plain on optional", function() Settings:String("nick") end)
try("undeclared", function() Settings:String("nope") end)
try("maybe on text", function() Settings:MaybeString("greeting") end)
Log:Info("in repo " .. Settings:For("/w/repo/sub"):String("tone"):Get())
Log:Info("plain key " .. Settings:For("/w/repo/sub"):String("greeting"):Get())
Log:Info("outside " .. Settings:For("/elsewhere"):String("tone"):Get())
Settings:MaybeString("nick").Changed:Connect(function(v) Log:Info("nick " .. tostring(v)) end)
Settings:String("greeting").Changed:Connect(function(v) Log:Info("greeting [" .. v .. "]") end)
Settings:Number("n").Changed:Connect(function(v) Log:Info("n " .. tostring(v)) end)
"#,
        r#"
it("refuses what H7 refuses", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs[1]):toContain("greeting is a setting of type string: read it with String")
    expect(h.Logs[2]):toContain("tok is a secret: read it with Secrets")
    expect(h.Logs[3]):toContain("nick is optional with no default: read it with MaybeString")
    expect(h.Logs[4]):toContain("nope is not a declared setting")
    expect(h.Logs[5]):toBe("info: maybe on text ok")
end)
it("reads an empty text as unset with MaybeString", function()
    local h = H7Test.new()
    h:Start()
    h:SetSetting("nick", "")
    h:SetSetting("nick", "bo")
    h:SetSetting("nick", "")
    h:SetSetting("greeting", "")
    expect({ h.Logs[9], h.Logs[10], h.Logs[11] }):toEqual({ "info: nick bo", "info: nick nil", "info: greeting []" })
end)
it("checks a set value against its declaration", function()
    local h = H7Test.new()
    h:Start()
    expect(function() h:SetSetting("n", "notanumber") end):toThrow("h7/setting_invalid")
    expect(function() h:SetSetting("n", 1.5) end):toThrow("h7/setting_invalid")
    expect(function() h:SetSetting("greeting", true) end):toThrow("h7/setting_invalid")
    expect(function() h:SetSetting("words", { 1 }) end):toThrow("h7/setting_invalid")
    h:SetSetting("n", 3)
    h:SetSetting("n", nil)
    expect({ h.Logs[9], h.Logs[10] }):toEqual({ "info: n 3", "info: n 1" })
end)
it("applies a folder value to a folder key in the repository", function()
    local h = H7Test.new()
    h.Git:SetStatus("/w/repo", { Root = "/w/repo", Branch = "main" })
    h:Session({ Cwd = "/w/repo/sub" })
    h:Session({ Cwd = "/elsewhere/x" })
    h:SetSetting("tone", "repo", "/w/repo")
    h:SetSetting("greeting", "repo", "/w/repo")
    h:SetSetting("tone", "out", "/elsewhere")
    h:Start()
    expect(h.Logs[6]):toBe("info: in repo repo")
    expect(h.Logs[7]):toBe("info: plain key hi")
    -- /elsewhere holds no thread (only /elsewhere/x): outside $workspace.
    expect(h.Logs[8]):toBe("info: outside hi")
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[settings.tone]\ntype = \"string\"\ndefault = \"hi\"\nfolder = true\n\n\
         [settings.nick]\ntype = \"string\"\noptional = true\n\n\
         [settings.tok]\ntype = \"string\"\noptional = true\nsecret = true\n\n\
         [settings.n]\ntype = \"int\"\ndefault = 1\n\n\
         [settings.words]\ntype = \"list\"\nitem = \"string\"\ndefault = []\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn set_setting_fires_when_the_old_value_was_nil() {
    let dir = plugin(
        "settings = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Settings = h7:GetService("Settings")
local Log = h7:GetService("Log")
assert(Settings:MaybeString("nick") == Settings:MaybeString("nick"), "one value per key")
Settings:MaybeString("nick").Changed:Connect(function(v) Log:Info("nick " .. tostring(v)) end)
"#,
        r#"
it("fires on the first set", function()
    local h = H7Test.new()
    h:Start()
    h:SetSetting("nick", "bo")
    expect(h.Logs):toEqual({ "info: nick bo" })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[settings.nick]\ntype = \"string\"\noptional = true\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn store_watch_fires_when_the_plugin_writes() {
    let dir = plugin(
        "storage = \"^2.0\"\nlog = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
local Log = h7:GetService("Log")
local Sessions = h7:GetService("Sessions")
local glob = Storage:GetStore("glob")
glob:Watch("k").Changed:Connect(function(v) Log:Info("k " .. tostring(v)) end)
Sessions.UserSent:Connect(function(_, m)
    if m.Text == "rm" then
        glob:Remove("k")
    else
        glob:Set("k", m.Text)
    end
end)
"#,
        r#"
it("fires on each change", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "a", From = "user", Attachments = 0 })
    h:Fire("Sessions.UserSent", s, { Text = "a", From = "user", Attachments = 0 })
    h:Fire("Sessions.UserSent", s, { Text = "rm", From = "user", Attachments = 0 })
    expect(h.Logs):toEqual({ "info: k a", "info: k nil" })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.glob]\nscope = \"global\"\nversion = 1\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn update_all_starts_jobs_only_for_newer_versions() {
    let dir = plugin(
        "plugins = { version = \"^2.0\", scopes = [\"manage\"], why = \"x\" }\nlog = \"^2.0\"",
        r#"
local Plugins = h7:GetService("Plugins")
local Log = h7:GetService("Log")
local jobs = Plugins:Update()
Log:Info("jobs " .. #jobs)
"#,
        r#"
it("skips downgrades and equal versions", function()
    local h = H7Test.new()
    h.Plugins:SetRegistry({
        { Name = "up", Version = "1.0.0-rc.10", Installed = "1.0.0-rc.9" },
        { Name = "down", Version = "0.5.0", Installed = "0.6.0" },
        { Name = "same", Version = "0.5.0", Installed = "0.5.0" },
        { Name = "minor", Version = "0.10.0", Installed = "0.9.0" },
        { Name = "absent", Version = "1.0.0" },
    })
    h:Start()
    expect(h.Logs):toEqual({ "info: jobs 2" })
    expect(h.Plugins.Calls):toEqual({ "Update" })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

/// A probe of the Plugins mock: each call's error code, or ok.
const PLUGINS_PROBE: &str = r#"
local Plugins = h7:GetService("Plugins")
local Log = h7:GetService("Log")
local function try(f)
    local ok, err = pcall(f)
    Log:Info(if ok then "ok" else string.match(tostring(err), "h7/[%w_]+") or tostring(err))
end
"#;

#[test]
fn the_plugins_mock_refuses_manage_without_the_scope() {
    let init = format!(
        "{PLUGINS_PROBE}\n\
         try(function() return Plugins.All end)\n\
         try(function() return Plugins:Install(\"git\") end)\n\
         try(function() return Plugins:Log() end)\n"
    );
    let dir = plugin(
        "plugins = \"^2.0\"\nlog = \"^2.0\"",
        &init,
        r#"
it("throws h7/scope_denied", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs):toEqual({ "info: h7/scope_denied", "info: h7/scope_denied", "info: h7/scope_denied" })
    expect(h.Plugins.Calls):toEqual({})
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn the_plugins_mock_refuses_what_the_host_refuses() {
    let init = format!(
        "{PLUGINS_PROBE}\n\
         try(function() return Plugins:Enable(\"probe\", false) end)\n\
         try(function() return Plugins:Enable(\"git\", \"false\") end)\n\
         try(function() return Plugins:Enable(\"builtin\", true) end)\n\
         try(function() return Plugins:Enable(\"nope\", true) end)\n\
         try(function() return Plugins:Enable(\"git\", false) end)\n\
         try(function() return Plugins:Remove(\"probe\") end)\n\
         try(function() return Plugins:Install(\"Bad Name\") end)\n\
         try(function() return Plugins:Install(\"git\") end)\n\
         try(function() return Plugins:Update(\"git\") end)\n\
         try(function() return Plugins:Remove(\"git\") end)\n"
    );
    let dir = plugin(
        "plugins = { version = \"^2.0\", scopes = [\"manage\"], why = \"x\" }\nlog = \"^2.0\"",
        &init,
        r#"
it("checks arguments, itself and a running job", function()
    local h = H7Test.new()
    h.Plugins:Set({ { Name = "git", State = "loaded" }, { Name = "probe", State = "loaded" } })
    h:Start()
    expect(h.Logs):toEqual({
        "info: h7/bad_argument",
        "info: h7/bad_argument",
        "info: h7/bad_argument",
        "info: h7/not_found",
        "info: ok",
        "info: h7/bad_argument",
        "info: h7/bad_argument",
        "info: ok",
        "info: h7/busy",
        "info: h7/busy",
    })
    expect(h.Plugins.Calls):toEqual({ "Enable git false", "Install git" })
    h.Plugins:Step("git", "declined")
end)
"#,
    );
    all_pass(&run(dir.path()));
}

/// The Registry and Detail scenario the real host answers the same way
/// (h7-server plugins_v2/manage/tests.rs runs it on the host).
const DETAIL_CONFORMANCE: &str = include_str!("conformance/plugins_detail.luau");

#[test]
fn the_plugins_mock_answers_registry_and_detail_as_the_host_does() {
    let dir = plugin(
        "plugins = { version = \"^2.0\", scopes = [\"manage\"], why = \"x\" }\nlog = \"^2.0\"",
        DETAIL_CONFORMANCE,
        r##"
it("matches the host", function()
    local h = H7Test.new()
    h.Plugins:SetRegistry({ code = "h7/unavailable", message = "the registry cannot be read" })
    h.Plugins:SetDetail("ghost", { code = "h7/unavailable", message = "the registry cannot be read" })
    h.Plugins:SetDetail("other", {
        Name = "other",
        Version = "0.5.0",
        Installed = "0.5.0",
        Readme = "# other",
        Captures = { { Name = "shot.txt", Text = "M a.rs" } },
        Permissions = { { Service = "basic", Scopes = { "input" }, Text = "Reads keys", Sensitivity = "basic" } },
    })
    h:Start()
    expect(h.Logs):toEqual({ "info: conformance ok" })
end)
"##,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn git_watch_fires_when_the_test_sets_the_status() {
    let dir = plugin(
        "git = { version = \"^2.0\", scopes = [\"read\"], why = \"x\" }\nlog = \"^2.0\"",
        r#"
local Git = h7:GetService("Git")
local Log = h7:GetService("Log")
Git:Watch("/w/src").Changed:Connect(function(v) Log:Info("git " .. tostring(v and v.Branch)) end)
"#,
        r#"
it("fires on each change", function()
    local h = H7Test.new()
    -- A thread runs in /w, so it is in $workspace.
    h:Session({ Cwd = "/w" })
    h:Start()
    h.Git:SetStatus("/w", { Branch = "main" })
    h.Git:SetStatus("/other", { Branch = "docs" })
    h.Git:SetStatus("/w", { Branch = "dev" })
    expect(h.Logs):toEqual({ "info: git main", "info: git dev" })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn agents_values_fire_when_the_test_adds_one() {
    let dir = plugin(
        "agents = { version = \"^2.0\", scopes = [\"read\"], why = \"x\" }\nlog = \"^2.0\"\n\
         sessions = \"^2.0\"",
        r#"
local Agents = h7:GetService("Agents")
local Log = h7:GetService("Log")
local Sessions = h7:GetService("Sessions")
Sessions.Opened:Connect(function(s)
    Agents:For(s).Changed:Connect(function(list) Log:Info("count " .. #list) end)
    Agents:Watch(s, "a2").Changed:Connect(function(a) Log:Info("a2 " .. a.Name) end)
end)
"#,
        r#"
it("fires on each new subagent", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.Opened", s)
    s:AddAgent({ Id = "a1", Name = "one" })
    s:AddAgent({ Id = "a2", Name = "two" })
    expect(h.Logs):toEqual({ "info: count 1", "info: count 2", "info: a2 two" })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn agents_scopes_are_checked_as_h7_checks_them() {
    // Start needs start, reads need read (start implies it), and a Mode
    // that turns approvals off needs Sessions' bypass: h7/scope_denied.
    let reads = plugin(
        "agents = { version = \"^2.0\", scopes = [\"read\"], why = \"x\" }\nlog = \"^2.0\"\n\
         sessions = \"^2.0\"",
        r#"
local Agents = h7:GetService("Agents")
local Log = h7:GetService("Log")
h7:GetService("Sessions").UserSent:Connect(function(s)
    Log:Info("for " .. #Agents:For(s):Get())
    local ok, err = pcall(function() return Agents:Start({ Cwd = "/w", Prompt = "p", Name = "n" }) end)
    Log:Info("start " .. tostring(ok) .. " " .. (if ok then "" else tostring(err.code or err)))
end)
"#,
        r#"
it("refuses Start without the start scope", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "go", From = "user", Attachments = 0 })
    expect(#h.Logs):toBe(2)
    expect(h.Logs[1]):toBe("info: for 0")
    expect(string.find(h.Logs[2], "scope_denied", 1, true) ~= nil):toBe(true)
    expect(#h.Agents.Started):toBe(0)
end)
"#,
    );
    all_pass(&run(reads.path()));
    let starts = plugin(
        "agents = { version = \"^2.0\", scopes = [\"start\"], why = \"x\" }\nlog = \"^2.0\"\n\
         sessions = \"^2.0\"",
        r#"
local Agents = h7:GetService("Agents")
local Log = h7:GetService("Log")
h7:GetService("Sessions").UserSent:Connect(function(s, m)
    Log:Info("for " .. #Agents:For(s):Get())
    local mode = if m.Text == "" then nil else m.Text
    local _, err = Agents:Start({ Cwd = "/w", Prompt = "p", Name = "n", Mode = mode }):Await()
    Log:Info("start " .. tostring(mode) .. " " .. (if err then err.code else "ok"))
end)
"#,
        r#"
it("needs Sessions' bypass for a Mode that turns approvals off", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "bypassPermissions", From = "user", Attachments = 0 })
    h:Fire("Sessions.UserSent", s, { Text = "", From = "user", Attachments = 0 })
    expect(h.Logs):toEqual({
        "info: for 0",
        "info: start bypassPermissions h7/scope_denied",
        "info: for 0",
        "info: start nil ok",
    })
end)
"#,
    );
    all_pass(&run(starts.path()));
}

#[test]
fn a_harness_shared_by_cases_reports_each_failed_spawn() {
    let dir = plugin(
        "tasks = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Tasks = h7:GetService("Tasks")
local Sessions = h7:GetService("Sessions")
Sessions.UserSent:Connect(function()
    Tasks:Spawn(function() error("lost") end)
end)
"#,
        r#"
local h = H7Test.new()
local s = h:Session({ Cwd = "/w" })
it("starts", function()
    h:Start()
end)
it("fails later", function()
    h:Fire("Sessions.UserSent", s, { Text = "x", From = "user", Attachments = 0 })
end)
it("fails again", function()
    h:Fire("Sessions.UserSent", s, { Text = "y", From = "user", Attachments = 0 })
end)
it("passes after", function()
    expect(h.Logs):toEqual({})
end)
"#,
    );
    let tests = run(dir.path());
    let got: Vec<_> = tests.iter().map(|t| t.ok).collect();
    assert_eq!(got, [true, false, false, true], "{tests:?}");
}

#[test]
fn module_names_are_case_sensitive() {
    let dir = plugin(
        "log = \"^2.0\"",
        "",
        r#"
it("refuses another case", function()
    expect(function() require("../src/State") end):toThrow("cannot require")
    expect(require("../src/state").n):toBe(1)
end)
"#,
    );
    fs::write(dir.path().join("src/state.luau"), "return { n = 1 }\n").unwrap();
    all_pass(&run(dir.path()));
}

#[test]
fn a_runaway_clock_and_log_fail_raise_errors() {
    let dir = plugin(
        "tasks = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Tasks = h7:GetService("Tasks")
local Log = h7:GetService("Log")
local function again() Tasks:Delay(0, again) end
Tasks:Delay(0, again)
local _, err = pcall(function() Log:Fail("empty", { who = "x" }) end)
Log:Info(typeof(err) .. " | " .. string.match(err, "probe/empty: .*"))
"#,
        r#"
it("stops a timer that re-arms itself", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs[1]):toBe("info: string | probe/empty: nothing for x")
    expect(function() h.Clock:Advance(1) end):toThrow("100000 timers")
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn log_problems_follow_the_real_hosts_rules() {
    // server/h7-server/src/services/log.rs: the plugin's own full code is
    // its code, an undeclared one still shows, another plugin's or a bad
    // one is h7/bad_argument, and so are vars that are not a table.
    let dir = plugin(
        "log = \"^2.0\"",
        r#"
local Log = h7:GetService("Log")
local function try(name, f)
    local ok, err = pcall(f)
    local text = if ok then (if type(err) == "table" then err.code .. "|" .. err.message else tostring(err)) else tostring(err)
    Log:Info(name .. " " .. tostring(ok) .. " " .. text)
end
try("full", function() return Log:Problem("probe/empty", { who = "b" }) end)
try("undeclared", function() return Log:Problem("nope") end)
try("other", function() return Log:Problem("other/x") end)
try("bad", function() return Log:Problem("Bad Code") end)
try("varsnum", function() return Log:Problem("empty", 3) end)
try("override", function() return Log:Problem("empty", { message = "my\n  words" }) end)
try("long", function() return Log:Problem("empty", { who = string.rep("w", 400) }) end)
try("plain", function() return Log:Problem("empty", { who = { 1 } }) end)
"#,
        r#"
it("matches H7", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs[1]):toBe("info: full true probe/empty|nothing for b")
    expect(h.Logs[2]):toBe("info: undeclared true probe/nope|probe/nope")
    expect(h.Logs[3]):toContain("other false")
    expect(h.Logs[3]):toContain("h7/bad_argument")
    expect(h.Logs[3]):toContain("belongs to another plugin")
    expect(h.Logs[4]):toContain("bad false")
    expect(h.Logs[4]):toContain("h7/bad_argument")
    expect(h.Logs[5]):toContain("varsnum false")
    expect(h.Logs[5]):toContain("h7/bad_argument: vars is a table, not a number")
    expect(h.Logs[6]):toBe("info: override true probe/empty|my words")
    expect(#h.Logs[7]):toBe(#"info: long true probe/empty|" + 300)
    expect(h.Logs[8]):toBe("info: plain true probe/empty|nothing for {who}")
    expect(h.Problems[2]):toBe("probe/nope: probe/nope")
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn log_problem_messages_fill_any_placeholder_name() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\nlog = \"^2.0\"\n\n\
         [errors.no_repo]\nlevel = \"warn\"\nmessage = \"missing {repo_path} ({n}, {ok})\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/init.luau"),
        "local Log = h7:GetService(\"Log\")\n\
         Log:Problem(\"no_repo\", { repo_path = \"/x\", n = 2, ok = true })\n",
    )
    .unwrap();
    fs::write(
        root.join("tests/probe.spec.luau"),
        r#"
it("fills underscored names", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Problems[1]):toBe("probe/no_repo: missing /x (2, true)")
end)
"#,
    )
    .unwrap();
    all_pass(&run(root));
}

#[test]
fn log_fail_raises_a_string_that_starts_with_the_code() {
    let dir = plugin(
        "log = \"^2.0\"",
        r#"
local Log = h7:GetService("Log")
local ok, err = pcall(function() Log:Fail("empty", { who = "b" }) end)
Log:Info(tostring(ok) .. " " .. typeof(err) .. " " .. string.match(err, "probe/empty: .*"))
"#,
        r#"
it("is a string, as in H7", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs[1]):toBe("info: false string probe/empty: nothing for b")
    expect(h.Problems[1]):toBe("probe/empty: nothing for b")
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn log_lines_take_a_string_and_json_fields_as_h7_does() {
    // Log:Info's fields are a JsonObject in H7: a function, a thread, a
    // caught error (userdata) or an array of fields raises h7/bad_argument.
    let dir = plugin(
        "log = \"^2.0\"",
        r#"
local Log = h7:GetService("Log")
local results = {}
local function try(name, f)
    local ok, err = pcall(f)
    table.insert(results, name .. " " .. tostring(ok) .. (if ok then "" else " " .. tostring(err)))
end
try("json", function() Log:Info("saved", { n = 1, tags = { "a" }, deep = { k = false } }) end)
try("fnfield", function() Log:Warn("x", { f = print }) end)
try("arrfield", function() Log:Warn("x", { 1, 2 }) end)
try("nilmsg", function() Log:Info(nil) end)
try("tblmsg", function() Log:Info({}) end)
try("thread", function() Log:Warn("save failed", { error = coroutine.create(print) }) end)
try("tostringed", function() Log:Warn("save failed", { error = tostring(print) }) end)
for _, r in results do
    Log:Info("R " .. r)
end
"#,
        r#"
it("refuses what H7 refuses", function()
    local h = H7Test.new()
    h:Start()
    local rs = {}
    for _, l in h.Logs do
        if string.sub(l, 1, 8) == "info: R " then
            table.insert(rs, string.sub(l, 9))
        end
    end
    expect(rs[1]):toBe("json true")
    for i = 2, 6 do
        expect(rs[i]):toContain(" false ")
        expect(rs[i]):toContain("h7/bad_argument")
    end
    expect(rs[7]):toBe("tostringed true")
end)
"#,
    );
    all_pass(&run(dir.path()));
}

/// A link at `link` to the file `target`, or false where links need rights
/// the test does not have (Windows without developer mode).
fn link(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(target, link);
    made.is_ok()
}

#[test]
fn links_out_of_the_plugin_are_refused() {
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.luau");
    fs::write(&secret, "return 1\n").unwrap();
    let dir = plugin(
        "tasks = \"^2.0\"",
        "",
        r#"
it("refuses a linked module", function()
    expect(function() require("../src/linked") end):toThrow("outside the plugin folder")
end)
it("refuses a linked snapshot", function()
    expect("x"):toMatchSnapshot("s")
end)
"#,
    );
    if !link(&secret, &dir.path().join("src/linked.luau")) {
        return;
    }
    fs::create_dir_all(dir.path().join("tests/snapshots")).unwrap();
    let snap = dir.path().join("tests/snapshots/probe.s.txt");
    assert!(link(&secret, &snap));
    let tests = run(dir.path());
    assert!(tests[0].ok, "{:?}", tests[0].message);
    assert!(!tests[1].ok);
    assert!(
        tests[1]
            .message
            .as_deref()
            .unwrap()
            .contains("outside the plugin folder"),
        "{:?}",
        tests[1].message
    );
    let update = Options {
        update: true,
        ..Options::default()
    };
    let tests = harness::run(dir.path(), &update).unwrap();
    assert!(!tests[1].ok);
    assert_eq!(fs::read_to_string(&secret).unwrap(), "return 1\n");
}

#[test]
fn restart_stops_the_old_instance() {
    let dir = plugin(
        "ui = \"^2.0\"\ninput = \"^2.0\"\nsessions = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Sessions = h7:GetService("Sessions")
local Log = h7:GetService("Log")
h7.Root:Cleanup(function() Log:Info("cleaned") end)
for _, s in Sessions.All:Get() do
    s.State.Changed:Connect(function(v) Log:Info("state " .. v) end)
    UI:InsertRow(s, { Id = "mine", Render = function() return UI.Text({ Text = "row" }) end })
end
local float = UI:Float({ Id = "f", Render = function() return UI.Text({ Text = "float" }) end })
Input:Map({ Action = "open", Keys = "<leader>o", Desc = "open", Run = function(inv) float:Open(inv.Window) end })
"#,
        r#"
it("cleans up on restart", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    local win = h:Window({ Columns = 20, Session = s })
    h:Start()
    win:Press("ctrl+space o")
    expect(win:Front()):toContain("float")
    h:Restart()
    expect(h.Logs):toEqual({ "info: cleaned" })
    expect(win:Front()):toBe("")
    expect(win:Transcript()):toBe("row")
    s:Set("State", "busy")
    h.Clock:Advance(0)
    expect(h.Logs):toEqual({ "info: cleaned", "info: state busy" })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[keys.open]\nkeys = \"<leader>o\"\ndescription = \"open\"\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn a_module_requires_relative_to_itself() {
    let dir = plugin(
        "log = \"^2.0\"",
        r#"
local Log = h7:GetService("Log")
local panel = require("./ui/panel")
Log:Info(panel.name .. " " .. tostring(rawequal(panel, require("./ui/theme"))))
"#,
        r#"
it("loads src/ui/theme", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs):toEqual({ "info: ui true" })
end)
"#,
    );
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("ui")).unwrap();
    fs::write(src.join("theme.luau"), "return { name = \"root\" }\n").unwrap();
    fs::write(src.join("ui/theme.luau"), "return { name = \"ui\" }\n").unwrap();
    fs::write(src.join("ui/panel.luau"), "return require(\"./theme\")\n").unwrap();
    all_pass(&run(dir.path()));
}

#[test]
fn global_records_and_refused_sets_keep_the_store_clean() {
    let dir = plugin(
        "storage = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
local cfg = Storage:GetRecord("cfg")
cfg:Set("a", 5)
assert(cfg:Get("b") == 5)
local notes = Storage:GetStore("notes"):For("c2")
assert(not notes:Set("k", { text = 1 }))
"#,
        r#"
it("keeps one global value and no empty target", function()
    local h = H7Test.new()
    h:Start()
    expect(h:Store("cfg")):toEqual({ [""] = 5 })
    expect(h:Store("notes")):toEqual({})
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.cfg]\nscope = \"global\"\nversion = 1\nrecord = true\n\n\
         [storage.stores.notes]\nscope = \"thread\"\nversion = 1\nschema = { text = \"string\" }\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn a_failed_migration_keeps_the_data_and_turns_the_store_off() {
    let dir = plugin(
        "storage = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
local Log = h7:GetService("Log")
Storage:Migrate("typed", 1, function(old) return { n = old.count } end)
Storage:Migrate("broken", 1, function(old)
    if old.count == 2 then error("boom") end
    return old
end)
local typed = Storage:GetStore("typed")
local ok, err = typed:Set("c", { n = 1 })
Log:Info(tostring(typed:Get("a")) .. " " .. tostring(ok) .. " " .. err.code)
"#,
        r#"
it("does not raise out of Start", function()
    local h = H7Test.new()
    h:SetStore("typed", 1, { a = { count = 1 }, b = { count = "x" } })
    h:SetStore("broken", 1, { a = { count = 1 }, b = { count = 2 } })
    h:Start()
    expect(h.Logs):toEqual({ "info: nil false h7/store_off" })
    expect(h:Store("typed")):toEqual({ a = { count = 1 }, b = { count = "x" } })
    expect(h:Store("broken")):toEqual({ a = { count = 1 }, b = { count = 2 } })
    expect(#h.Problems):toBe(2)
    expect(h.Problems[1]):toContain("store typed version 1")
    expect(h.Problems[1]):toContain("value.n should be a number")
    expect(h.Problems[2]):toContain("boom")
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.typed]\nscope = \"global\"\nversion = 2\nschema = { n = \"number\" }\n\n\
         [storage.stores.broken]\nscope = \"global\"\nversion = 2\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn only_the_last_migration_step_meets_the_schema() {
    let dir = plugin(
        "storage = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
Storage:Migrate("steps", 1, function(old) return { mid = tostring(old.count) } end)
Storage:Migrate("steps", 2, function(old) return { n = tonumber(old.mid) * 2 } end)
"#,
        r#"
it("lets the v2 shape differ from the v3 schema", function()
    local h = H7Test.new()
    h:SetStore("steps", 1, { a = { count = 4 } })
    h:Start()
    expect(h.Problems):toEqual({})
    expect(h:Store("steps")):toEqual({ a = { n = 8 } })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.steps]\nscope = \"global\"\nversion = 3\nschema = { n = \"number\" }\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn a_store_without_a_version_checks_the_v0_step_against_the_schema() {
    let dir = plugin(
        "storage = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
Storage:Migrate("plain", 0, function(old) return { n = "x" } end)
"#,
        r#"
it("refuses a v0 import the schema does not allow", function()
    local h = H7Test.new()
    h:SetStore("plain", 0, { a = { count = 1 } })
    h:Start()
    expect(#h.Problems):toBe(1)
    expect(h.Problems[1]):toContain("h7/store_off")
    expect(h.Problems[1]):toContain("value.n should be a number")
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.plain]\nscope = \"global\"\nschema = { n = \"number\" }\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn a_missing_migration_step_turns_the_store_off() {
    let dir = plugin(
        "storage = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
local Log = h7:GetService("Log")
Storage:Migrate("gap", 1, function(old) return { mid = old.count } end)
local ok, err = Storage:GetStore("gap"):Set("c", { n = 1 })
Log:Info(tostring(ok) .. " " .. err.code)
"#,
        r#"
it("names the missing version", function()
    local h = H7Test.new()
    h:SetStore("gap", 1, { a = { count = 4 } })
    h:Start()
    expect(h.Logs):toEqual({ "info: false h7/store_off" })
    expect(#h.Problems):toBe(1)
    expect(h.Problems[1]):toContain("h7/store_off")
    expect(h.Problems[1]):toContain("from version 2")
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.gap]\nscope = \"global\"\nversion = 3\nschema = { n = \"number\" }\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn an_old_store_with_no_migrate_steps_is_not_served_as_current() {
    let dir = plugin(
        "storage = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
local Log = h7:GetService("Log")
Log:Info(tostring(Storage:GetStore("old"):Get("a")))
"#,
        r#"
it("turns the store off", function()
    local h = H7Test.new()
    h:SetStore("old", 1, { a = { count = 4 } })
    h:Start()
    expect(h.Logs):toEqual({ "info: nil" })
    expect(#h.Problems):toBe(1)
    expect(h.Problems[1]):toContain("store old has no Migrate step from version 1")
    expect(h:Store("old")):toEqual({ a = { count = 4 } })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.old]\nscope = \"global\"\nversion = 2\nschema = { n = \"number\" }\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn snapshot_names_are_lowercase() {
    let dir = plugin(
        "tasks = \"^2.0\"",
        "",
        r#"
it("refuses Bar", function()
    expect(function() expect("x"):toMatchSnapshot("Bar") end):toThrow("lowercase")
end)
"#,
    );
    let update = Options {
        update: true,
        ..Options::default()
    };
    all_pass(&harness::run(dir.path(), &update).unwrap());
    assert!(!dir.path().join("tests/snapshots/probe.Bar.txt").exists());
}

#[test]
fn a_removed_row_loses_the_window_focus() {
    let dir = plugin(
        "ui = \"^2.0\"\ninput = \"^2.0\"\nsessions = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Sessions = h7:GetService("Sessions")
local Log = h7:GetService("Log")
local rows = {}
for _, s in Sessions.All:Get() do
    table.insert(rows, UI:InsertRow(s, { Id = "mine", Render = function() return UI.Text({ Text = "row" }) end }))
end
UI:Decorate({
    Id = "d",
    Rows = "custom",
    Render = function() return UI.Text({ Text = "*" }) end,
    OnActivate = function(row) Log:Info("activate " .. row.Id) end,
})
Input:Map({ Action = "drop", Keys = "<leader>d", Desc = "drop", Run = function(inv)
    Log:Info("row " .. tostring(inv.Row and inv.Row.Id))
    for _, row in rows do row:Remove() end
end })
"#,
        r#"
it("after Restart", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    local win = h:Window({ Session = s })
    h:Start()
    win:FocusRow("mine")
    h:Restart()
    expect(function() win:Press("enter") end):toThrow("nothing handles enter")
    expect(h.Logs):toEqual({})
end)
it("after its handle removes it", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    local win = h:Window({ Session = s })
    h:Start()
    win:FocusRow("mine")
    win:Press("ctrl+space d")
    win:Press("ctrl+space d")
    expect(function() win:Press("enter") end):toThrow("nothing handles enter")
    expect(h.Logs):toEqual({ "info: row mine", "info: row nil" })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[keys.drop]\nkeys = \"<leader>d\"\ndescription = \"drop\"\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn the_input_mock_binds_what_plugin_toml_declares_as_the_server_does() {
    let dir = plugin(
        "input = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Input = h7:GetService("Input")
local Log = h7:GetService("Log")
local function try(f)
    local ok, err = pcall(f)
    Log:Info(if ok then "ok" else tostring(string.match(tostring(err), "h7/[%w_]+")))
end
-- MapSpec.Keys and Mode are hints: plugin.toml binds ctrl+g.
Input:Map({ Action = "go", Keys = "ctrl+x", Mode = "surface", Desc = "lua", Run = function()
    Log:Info("go")
end })
try(function() Input:Map({ Action = "ghost", Keys = "ctrl+y", Desc = "x", Run = function() end }) end)
try(function() Input:Command({ Name = "ghost", Description = "x", Run = function() end }) end)
Log:Info("leader " .. Input.Leader:Get())
Log:Info("keys " .. table.concat(Input:KeysFor("probe.go"):Get(), ",") .. " bare " .. #Input:KeysFor("go"):Get())
local all = Input.Bindings:Get()
local b = all[1]
Log:Info(table.concat({ tostring(#all), b.Action, table.concat(b.Keys, ","), b.Mode, b.Desc, b.Source, table.concat(b.Conflicts, ",") }, " "))
"#,
        r#"
it("binds from plugin.toml and answers as the server does", function()
    local h = H7Test.new()
    local win = h:Window({})
    h:Start()
    expect(function() win:Press("ctrl+x") end):toThrow("nothing handles ctrl+x")
    expect(function() win:Press("ctrl+c") end):toThrow("nothing handles ctrl+c")
    win:Press("ctrl+g")
    expect(h.Logs):toEqual({
        "info: h7/lazy_undeclared",
        "info: h7/lazy_undeclared",
        "info: leader ctrl+space",
        "info: keys ctrl+g bare 0",
        "info: 1 probe.go ctrl+g global toml default h7",
        "info: go",
    })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[keys.go]\nkeys = [\"ctrl+g\", \"ctrl+c\"]\ndescription = \"toml\"\nmode = \"global\"\n",
    );
    all_pass(&run(dir.path()));
}

#[test]
fn a_failed_spawn_at_spec_load_fails_the_load() {
    let dir = plugin(
        "tasks = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Tasks = h7:GetService("Tasks")
local Sessions = h7:GetService("Sessions")
Sessions.UserSent:Connect(function()
    Tasks:Spawn(function() error("lost at load") end)
end)
"#,
        r#"
local h = H7Test.new()
local s = h:Session({ Cwd = "/w" })
h:Start()
h:Fire("Sessions.UserSent", s, { Text = "x", From = "user", Attachments = 0 })
it("never runs", function() end)
"#,
    );
    let err = harness::run(dir.path(), &Options::default()).unwrap_err();
    assert!(err.contains("lost at load"), "{err}");
}

#[test]
fn a_case_checks_every_harness_before_it_fails() {
    let dir = plugin(
        "tasks = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Tasks = h7:GetService("Tasks")
local Sessions = h7:GetService("Sessions")
Sessions.UserSent:Connect(function(_, m)
    Tasks:Spawn(function() error("lost " .. m.Text) end)
end)
"#,
        r#"
it("fails once for both", function()
    for _, text in { "one", "two" } do
        local h = H7Test.new()
        local s = h:Session({ Cwd = "/w" })
        h:Start()
        h:Fire("Sessions.UserSent", s, { Text = text, From = "user", Attachments = 0 })
    end
end)
it("starts clean", function() end)
"#,
    );
    let tests = run(dir.path());
    let got: Vec<_> = tests.iter().map(|t| t.ok).collect();
    assert_eq!(got, [false, true], "{tests:?}");
    let message = tests[0].message.as_deref().unwrap();
    assert!(message.contains("lost one"), "{message}");
}

#[test]
fn exec_runs_only_the_listed_programs() {
    let dir = plugin(
        "exec = { version = \"^2.0\", programs = [\"git\"], why = \"reads the branch\" }\nlog = \"^2.0\"",
        r#"
local Exec = h7:GetService("Exec")
local Log = h7:GetService("Log")
local r = Exec:Run({ Program = "git", Args = { "status" } }):Await()
Log:Info("git " .. r.Code)
local _, err = Exec:Run({ Program = "rm" }):Await()
Log:Info("rm " .. err.code)
Log:Info("has " .. tostring(Exec:Has("git")) .. " " .. tostring(Exec:Has("rm")))
"#,
        r#"
it("refuses a program plugin.toml does not list, stub or not", function()
    local h = H7Test.new()
    h.Exec:Stub("git", nil, { Code = 0, Stdout = "", Stderr = "", Truncated = false, DurationMs = 1 })
    h.Exec:Stub("rm", nil, { Code = 0, Stdout = "", Stderr = "", Truncated = false, DurationMs = 1 })
    h:Start()
    expect(h.Logs):toEqual({ "info: git 0", "info: rm h7/exec_denied", "info: has true false" })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn exec_checks_the_spec_like_h7() {
    let dir = plugin(
        "exec = { version = \"^2.0\", programs = [\"git\", \"gh\", \"jq\"], why = \"reads the branch\" }\nlog = \"^2.0\"",
        r#"
local Exec = h7:GetService("Exec")
local Log = h7:GetService("Log")
local function try(spec)
    local ok, f = pcall(Exec.Run, Exec, spec)
    if not ok then
        return "throws " .. (string.match(tostring(f), "h7/[%w_]+") or tostring(f))
    end
    local r, err = f:Await()
    return if r then "ok" else err.code
end
Log:Info("git " .. try({ Program = "git" }))
Log:Info("gh " .. try({ Program = "gh" }))
Log:Info("jq " .. try({ Program = "jq" }))
for _, name in { "PATH", "Path", "PATHEXT", "LD_PRELOAD", "DYLD_INSERT_LIBRARIES" } do
    Log:Info(name .. " " .. try({ Program = "git", Env = { [name] = "/x" } }))
end
Log:Info("name " .. try({ Program = "git", Env = { ["A=B"] = "x" } }))
Log:Info("timeout " .. try({ Program = "git", TimeoutMs = 0 }))
Log:Info("cwd " .. try({ Program = "git", Cwd = 5 }))
Log:Info("spec " .. try(nil))
Log:Info("program " .. try({}))
Log:Info("session " .. try({ Program = "git", Session = "s1" }))
Log:Info("has " .. tostring(Exec:Has("git")) .. " " .. tostring(Exec:Has("gh")) .. " " .. tostring(Exec:Has("jq")))
"#,
        r#"
it("fails and throws where H7 does", function()
    local h = H7Test.new()
    h.Exec:Stub("git", nil, { Code = 0, Stdout = "", Stderr = "", Truncated = false, DurationMs = 1 })
    h.Exec:Stub("gh", nil, { code = "h7/exec_not_found", message = "gh is not on the PATH" })
    h:Start()
    expect(h.Logs):toEqual({
        "info: git ok",
        "info: gh h7/exec_not_found",
        "info: jq h7/exec_not_found",
        "info: PATH h7/exec_denied",
        "info: Path h7/exec_denied",
        "info: PATHEXT h7/exec_denied",
        "info: LD_PRELOAD h7/exec_denied",
        "info: DYLD_INSERT_LIBRARIES h7/exec_denied",
        "info: name h7/bad_argument",
        "info: timeout h7/bad_argument",
        "info: cwd h7/bad_argument",
        "info: spec throws h7/bad_argument",
        "info: program throws h7/bad_argument",
        "info: session throws h7/bad_argument",
        "info: has true false false",
    })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn net_reaches_only_the_listed_hosts() {
    let dir = plugin(
        "net = { version = \"^2.0\", hosts = [\"api.example.com\", \"*.cdn.example.com\", \"http://127.0.0.1:8080\", \"http://localhost\", \"1.2.3.4\", \"http://[::1]:8080\"], why = \"fetches data\" }\nlog = \"^2.0\"",
        r#"
local Net = h7:GetService("Net")
local Log = h7:GetService("Log")
for _, url in {
    "https://api.example.com/v1",
    "https://a.cdn.example.com/x",
    "http://127.0.0.1:8080/ok",
    "https://evil.com/",
    "http://api.example.com/v1",
    "https://cdn.example.com/x",
    "http://127.0.0.1:9090/",
    "http://localhost:80/x",
    "https://1.2.3.4/",
    "http://[::1]:8080/",
    "http://[::1]:9090/",
    "https://api.example.com:443@evil.com/",
    "https://api.example.com./",
} do
    local r, err = Net:Get(url):Await()
    Log:Info(if r then url .. " " .. r.Status else url .. " " .. err.code)
end
local r = Net:Get("https://api.example.com/v1"):Await()
local _, jerr = r:Json()
Log:Info("json " .. jerr.code)
"#,
        r#"
it("refuses a host plugin.toml does not list, stub or not", function()
    local h = H7Test.new()
    for _, url in { "https://api.example.com/v1", "https://a.cdn.example.com/x", "http://127.0.0.1:8080/ok",
        "https://evil.com/", "http://api.example.com/v1", "https://cdn.example.com/x", "http://127.0.0.1:9090/",
        "http://localhost:80/x", "https://1.2.3.4/", "http://[::1]:8080/", "http://[::1]:9090/",
        "https://api.example.com:443@evil.com/", "https://api.example.com./" } do
        h.Net:Stub(url, { Status = 200, Body = "not json" })
    end
    h:Start()
    expect(h.Logs):toEqual({
        "info: https://api.example.com/v1 200",
        "info: https://a.cdn.example.com/x 200",
        "info: http://127.0.0.1:8080/ok 200",
        "info: https://evil.com/ h7/net_host_denied",
        "info: http://api.example.com/v1 h7/net_host_denied",
        "info: https://cdn.example.com/x h7/net_host_denied",
        "info: http://127.0.0.1:9090/ h7/net_host_denied",
        "info: http://localhost:80/x 200",
        "info: https://1.2.3.4/ h7/net_host_denied",
        "info: http://[::1]:8080/ 200",
        "info: http://[::1]:9090/ h7/net_host_denied",
        "info: https://api.example.com:443@evil.com/ h7/net_host_denied",
        "info: https://api.example.com./ 200",
        "info: json h7/json",
    })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn a_timer_tells_when_it_fires_next() {
    let dir = plugin(
        "tasks = \"^2.0\"\nlog = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Tasks = h7:GetService("Tasks")
local Log = h7:GetService("Log")
local Sessions = h7:GetService("Sessions")
local once = Tasks:Delay(100, function() end)
local tick = Tasks:Every(300, function() end)
Log:Info("next " .. once:Next() .. " " .. tick:Next())
Sessions.UserSent:Connect(function()
    Log:Info("later " .. tostring(once:Next()) .. " " .. tostring(tick:Next()) .. " " .. tostring(once.Cancel))
    tick:Remove()
    Log:Info("removed " .. tostring(tick:Next()))
end)
"#,
        r#"
it("gives the due time while live, then nil", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h.Clock:Advance(300)
    h:Fire("Sessions.UserSent", s, { Text = "x", From = "user", Attachments = 0 })
    expect(h.Logs):toEqual({ "info: next 100 300", "info: later nil 600 nil", "info: removed nil" })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

/// approvals and git, ported to v2 (plan M8.2), pass their own specs here
/// too, so a harness change that breaks them fails in this crate.
#[test]
fn the_approvals_and_git_ports_pass() {
    for name in ["approvals", "git"] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins")
            .join(name);
        assert!(harness::is_v2(&dir), "{name}");
        let tests = harness::run(&dir, &Options::default()).unwrap();
        assert!(!tests.is_empty(), "{name}");
        all_pass(&tests);
    }
}

#[test]
fn a_narrower_that_raises_yields_or_overruns_asks() {
    let dir = plugin(
        "approvals = { version = \"^2.0\", scopes = [\"narrow\"] }",
        r#"
local Approvals = h7:GetService("Approvals")
Approvals:Narrow(function(req)
    local how = req.Tool.Input.how
    if how == "raise" then
        error("broken")
    elseif how == "yield" then
        coroutine.yield()
    elseif how == "loop" then
        while true do end
    elseif how == "bad" then
        return { Verdict = "allow" }
    elseif how == "deny" then
        return { Verdict = "deny", Reason = "no" }
    end
    return nil
end)
"#,
        r#"
local function ask(how)
    local h = H7Test.new()
    h:Start()
    return h:Approve({ Tool = { Name = "Bash", Input = { how = how, command = "ls" } } })
end
it("asks", function()
    expect(ask("raise")):toEqual({ Verdict = "ask" })
    expect(ask("yield")):toEqual({ Verdict = "ask" })
    expect(ask("loop")):toEqual({ Verdict = "ask" })
    expect(ask("bad")):toEqual({ Verdict = "ask" })
end)
it("passes and denies", function()
    expect(ask("pass")):toBeNil()
    expect(ask("deny")):toEqual({ Verdict = "deny", Reason = "no" })
end)
it("has its narrower set", function()
    local h = H7Test.new()
    h:Start()
    expect(h:Narrowing()):toBe(true)
end)
"#,
    );
    let tests = run(dir.path());
    assert_eq!(tests.len(), 3);
    all_pass(&tests);
}

#[test]
fn git_and_agents_reach_only_the_workspace_and_its_worktree_roots() {
    // A chat in a linked worktree: its main repository is outside
    // $workspace, but a worktree beside it may be made and run in.
    let dir = plugin(
        "agents = { version = \"^2.0\", scopes = [\"start\"], why = \"x\" }\n\
         git = { version = \"^2.0\", scopes = [\"write\"], why = \"x\" }\nlog = \"^2.0\"",
        r#"
local Agents = h7:GetService("Agents")
local Git = h7:GetService("Git")
local Log = h7:GetService("Log")
local function try(name, f)
    local _, err = f:Await()
    Log:Info(name .. " " .. (if err then err.code else "ok"))
end
local here = "/w/repo.worktrees/docs"
try("fetch main", Git:Fetch("/w/repo", "origin"))
try("list main", Git:Worktrees("/w/repo"))
try("fetch here", Git:Fetch(here, "origin"))
try("add away", Git:AddWorktree(here, "b", "/w/away/b"))
try("start beside", Agents:Start({ Cwd = "/w/repo.worktrees/b", Prompt = "p", Name = "n" }))
try("add beside", Git:AddWorktree(here, "b", "/w/repo.worktrees/b"))
try("start away", Agents:Start({ Cwd = "/w/away", Prompt = "p", Name = "n" }))
try("start beside", Agents:Start({ Cwd = "/w/repo.worktrees/b", Prompt = "p", Name = "n" }))
"#,
        r#"
it("refuses folders outside $workspace and worktrees outside a root", function()
    local h = H7Test.new()
    h.Git:SetWorktrees("/w/repo", {
        { Path = "/w/repo", Branch = "main", Head = "a", Main = true, Locked = false, Prunable = false },
        { Path = "/w/repo.worktrees/docs", Branch = "docs", Head = "a", Main = false, Locked = false, Prunable = false },
    })
    h:Session({ Cwd = "/w/repo.worktrees/docs" })
    h:Start()
    expect(h.Logs):toEqual({
        "info: fetch main h7/git_denied",
        "info: list main h7/git_denied",
        "info: fetch here ok",
        "info: add away h7/git_denied",
        "info: start beside h7/agents_denied",
        "info: add beside ok",
        "info: start away h7/agents_denied",
        "info: start beside ok",
    })
end)
"#,
    );
    all_pass(&run(dir.path()));
}

/// The Storage mock answers as the host does (h7-server
/// services/storage.rs): a thread with no chat yet, a store that is off,
/// Migrate's checks and an undeclared store.
#[test]
fn the_storage_mock_answers_as_the_host_does() {
    let dir = plugin(
        "storage = \"^2.0\"\nlog = \"^2.0\"\nsessions = \"^2.0\"",
        r#"
local Storage = h7:GetService("Storage")
local Sessions = h7:GetService("Sessions")
local Log = h7:GetService("Log")
local function code(f): string
    local ok, err = pcall(f)
    return if ok then "ok" else (string.match(tostring(err), "h7/[%w_]+") or tostring(err))
end
local function keep(x) return x end
local checks = {
    code(function() Storage:Migrate("marks", 1, keep) end),
    code(function() Storage:Migrate("marks", 0.5, keep) end),
    code(function() Storage:Migrate("marks", -1, keep) end),
    code(function() Storage:Migrate("marks", 0, keep) end),
    code(function() Storage:Migrate("marks", 0, keep) end),
    code(function() Storage:GetStore("nope") end),
    code(function() Storage:GetStore("marks"):Get("k") end),
    code(function() Storage:GetStore("marks"):For({ Cwd = "/w" }) end),
}
Log:Info("checks " .. table.concat(checks, " "))
Storage:Migrate("gone", 1, function(old) error("boom") end)
local gone = Storage:GetStore("gone")
local got = gone:Get("a")
local ran = false
local ok, err = gone:Update("a", function() ran = true; return 2 end)
gone:Remove("a")
Log:Info(table.concat({ "off", tostring(got), tostring(ok), err and err.code or "-", tostring(ran), tostring(#gone:Keys()) }, " "))
local marks = Storage:GetStore("marks")
local seen = Storage:GetRecord("seen")
Sessions.UserSent:Connect(function(s, m)
    local mine = marks:For(s)
    local set, why = mine:Set("k", m.Text)
    local up, upWhy = seen:Update(s, function() return { n = 1 } end)
    Log:Info(table.concat({
        tostring(mine:Get("k")), tostring(#mine:Keys()), tostring(set), why and why.code or "-",
        tostring(up), upWhy and upWhy.code or "-", tostring(seen:Get(s) and seen:Get(s).n),
    }, " "))
end)
"#,
        r#"
it("answers as the host does", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w", ChatId = false })
    h:SetStore("gone", 1, { a = { n = 1 } })
    h:Start()
    expect(h.Logs[1]):toBe("info: checks h7/bad_argument h7/bad_argument h7/bad_argument ok h7/bad_argument h7/bad_argument h7/bad_argument h7/bad_argument")
    expect(h.Logs[2]):toBe("info: off nil false h7/store_off false 0")
    expect(h:Store("gone")):toEqual({ a = { n = 1 } })
    expect(h.Problems[1]):toContain("h7/store_off")
    -- No chat yet: reads as empty, writes refused.
    h:Fire("Sessions.UserSent", s, { Text = "one", From = "user", Attachments = 0 })
    expect(h.Logs[3]):toBe("info: nil 0 false h7/store_no_chat false h7/store_no_chat nil")
    -- The agent started: the same calls now keep their values.
    s:Set("ChatId", "c1")
    h:Fire("Sessions.UserSent", s, { Text = "two", From = "user", Attachments = 0 })
    expect(h.Logs[4]):toBe("info: two 1 true - true - 1")
    expect(h:Store("marks")):toEqual({ c1 = { k = "two" } })
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[storage.stores.marks]\nscope = \"thread\"\nversion = 1\nschema = \"string\"\n\n\
         [storage.stores.gone]\nscope = \"global\"\nversion = 2\nschema = \"any\"\n",
    );
    all_pass(&run(dir.path()));
}

/// A plugin that runs Chat on each message ("rename", "pin",
/// "transcript [limit]") and logs what came back: a value or an error code.
const CHAT_PROBE: &str = r#"
local Chat = h7:GetService("Chat")
local Log = h7:GetService("Log")
local function try(name, f)
    local ok, out = pcall(f)
    Log:Info(name .. " " .. (if ok then tostring(out) else (string.match(tostring(out), "h7/[%w_]+") or tostring(out))))
end
Chat.Changed:Connect(function(c)
    Log:Info("changed " .. c.Id .. " " .. tostring(c.Name) .. " " .. tostring(c.Pinned))
end)
h7:GetService("Sessions").UserSent:Connect(function(s, m)
    local limit = tonumber(string.match(m.Text, "^transcript (%d+)$"))
    if m.Text == "rename" then
        try("rename", function() return Chat:Rename(s, "  two\n  lines ") end)
    elseif m.Text == "pin" then
        try("pin", function() Chat:Pin(s, true) return "ok" end)
    elseif string.match(m.Text, "^transcript") then
        local entries, err = Chat:Transcript(s, limit):Await()
        Log:Info(m.Text .. " " .. (if entries then tostring(#entries) else err.code))
    end
end)
"#;

const CHAT_SAY: &str = r#"
local function say(h, session, text)
    h:Fire("Sessions.UserSent", session, { Text = text, From = "user", Attachments = 0 })
end
local function sorted(list)
    local out = table.clone(list)
    table.sort(out)
    return out
end
"#;

#[test]
fn the_chat_mock_checks_its_scopes() {
    let none = plugin(
        "chat = \"^2.0\"\nlog = \"^2.0\"\nsessions = \"^2.0\"",
        CHAT_PROBE,
        r#"
it("refuses Changed without read", function()
    local h = H7Test.new()
    expect(function() h:Start() end):toThrow("h7/scope_denied")
end)
"#,
    );
    all_pass(&run(none.path()));
    let read = plugin(
        "chat = { version = \"^2.0\", scopes = [\"read\"], why = \"x\" }\n\
         log = \"^2.0\"\nsessions = \"^2.0\"",
        CHAT_PROBE,
        &format!(
            "{CHAT_SAY}{}",
            r#"
it("refuses writes with read alone", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w", ChatId = "c1" })
    h:Start()
    say(h, s, "rename")
    say(h, s, "pin")
    -- Each message said is in the transcript.
    say(h, s, "transcript")
    expect(sorted(h.Logs)):toEqual({
        "info: pin h7/scope_denied",
        "info: rename h7/scope_denied",
        "info: transcript 3",
    })
end)
"#
        ),
    );
    all_pass(&run(read.path()));
}

#[test]
fn the_chat_mock_behaves_as_the_real_host() {
    let dir = plugin(
        "chat = { version = \"^2.0\", scopes = [\"write\"], why = \"x\" }\n\
         log = \"^2.0\"\nsessions = \"^2.0\"",
        CHAT_PROBE,
        &format!(
            "{CHAT_SAY}{}",
            r#"
it("cleans names, fires Changed, limits transcripts", function()
    local h = H7Test.new()
    local entries = {}
    for i = 1, 6000 do
        entries[i] = { Type = "user", Id = tostring(i), Text = "m" }
    end
    local s = h:Session({ Cwd = "/w", ChatId = "c1", Transcript = entries })
    h:Start()
    say(h, s, "rename")
    say(h, s, "pin")
    h:RenameAsUser(s, "mine")
    say(h, s, "transcript")
    say(h, s, "transcript 20")
    say(h, s, "transcript 9000")
    expect(sorted(h.Logs)):toEqual({
        "info: changed c1 mine true",
        "info: changed c1 two lines false",
        "info: changed c1 two lines true",
        "info: pin ok",
        "info: rename two lines",
        "info: transcript 20 20",
        "info: transcript 500",
        "info: transcript 9000 5000",
    })
end)
it("refuses a thread with no chat, and a backend it cannot read", function()
    local h = H7Test.new()
    local fresh = h:Session({ Cwd = "/w", ChatId = false, Transcript = { { Type = "user", Id = "1", Text = "m" } } })
    local codex = h:Session({ Cwd = "/w", Backend = "codex" })
    h:Start()
    expect(fresh.ChatId:Get()):toBeNil()
    say(h, fresh, "rename")
    say(h, fresh, "pin")
    say(h, fresh, "transcript")
    say(h, codex, "transcript")
    expect(h.Logs):toEqual({
        "info: rename h7/unavailable",
        "info: pin h7/unavailable",
        "info: transcript 0",
        "info: transcript h7/unavailable",
    })
end)
"#
        ),
    );
    all_pass(&run(dir.path()));
}

// `h7 plugin new --with tools` made a plugin whose own test failed at
// once: "Tools:Register is not in the test harness yet".
#[test]
fn tools_register_as_h7_checks_them_and_call_tool_runs_them() {
    let dir = plugin(
        "tools = \"^2.0\"\nlog = \"^2.0\"",
        r#"
local Tools = h7:GetService("Tools")
local Log = h7:GetService("Log")
Tools.Called:Connect(function(cx, name, verdict)
    Log:Info(name .. " " .. verdict .. " " .. cx.CallId)
end)
Tools:Register({
    Name = "hello",
    Handler = function(input, cx)
        return { Text = "hello " .. (input.name or "") .. " in " .. cx.Session.Cwd }
    end,
})
Tools:Register({
    Name = "data",
    Input = { type = "object" },
    Handler = function(input) return { Json = { twice = input.n * 2 } } end,
})
local bad = Tools:Register({ Name = "bad", Handler = function() return { Text = "a", Error = "b" } end })
Tools:Register({ Name = "drop", Handler = function() bad:Remove() return { Text = "dropped" } end })
for _, spec in {
    { Name = "undeclared", Handler = print },
    { Name = "hello", Handler = print },
    { Name = "other", Input = { type = "string" }, Handler = print },
    { Name = "other" },
} do
    local ok, err = pcall(Tools.Register, Tools, spec)
    Log:Info(if ok then "took " .. spec.Name else string.match(tostring(err), "Tools:Register: .*"))
end
"#,
        r#"
it("registers declared tools and runs them as the agent would", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs):toEqual({
        'info: Tools:Register: "undeclared" is not declared; add [tools.undeclared] to plugin.toml',
        'info: Tools:Register: "hello" is registered already; Remove its handle first',
        "info: Tools:Register: Input differs from the schema [tools.other] declares in plugin.toml; "
            .. "the agent sees that one, so change it there or leave Input out",
        "info: Tools:Register: Handler is a function",
    })
    h.Logs = {}
    expect(h:CallTool("hello", { name = "Ada" })):toEqual({ Text = "hello Ada in /home/tester/project" })
    local s = h:Session({ Cwd = "/w/here" })
    expect(h:CallTool("hello", {}, s)):toEqual({ Text = "hello  in /w/here" })
    expect(h:CallTool("data", { n = 2 })):toEqual({ Json = { twice = 4 } })
    expect(h:CallTool("bad", {})):toEqual({ Error = "h7/tool_output: return one of Text, Json or Error" })
    expect(h:CallTool("drop", {})):toEqual({ Text = "dropped" })
    expect(h.Logs):toEqual({
        "info: hello allowed call1",
        "info: hello allowed call2",
        "info: data allowed call3",
        "info: bad allowed call4",
        "info: drop allowed call5",
    })
    expect(function() h:CallTool("bad", {}) end):toThrow()
    expect(function() h:CallTool("nope", {}) end):toThrow()
end)
"#,
    );
    append_manifest(
        dir.path(),
        "[tools.hello]\ndescription = \"Says hello\"\n\n\
         [tools.data]\ndescription = \"Doubles n\"\n\n\
         [tools.bad]\ndescription = \"Returns two results\"\n\n\
         [tools.drop]\ndescription = \"Removes bad\"\n\n\
         [tools.other]\ndescription = \"Has no handler\"\n",
    );
    let tests = run(dir.path());
    assert_eq!(tests.len(), 1);
    all_pass(&tests);
}

/// The plugin's files are source text, never bytecode: a `src` file that
/// starts like a binary chunk is refused before `luau_load` sees it.
#[test]
fn a_source_file_that_looks_like_bytecode_is_refused() {
    let dir = plugin(
        "log = \"^2.0\"",
        "\u{0}message from a fake chunk",
        r#"
it("refuses the binary chunk", function()
    local h = H7Test.new()
    local ok, err = pcall(function() h:Start() end)
    expect(ok):toBe(false)
    expect(string.find(tostring(err), "binary chunk", 1, true) ~= nil):toBe(true)
    expect(string.find(tostring(err), "fake chunk", 1, true) == nil):toBe(true)
end)
"#,
    );
    all_pass(&run(dir.path()));
}

/// The Plugins conformance script, which H7's own test reads too
/// (server/h7-server/src/plugins_v2/settings_keys/tests.rs): the mock
/// must answer SettingsOf, SaveSettings, KeysOf, Rebind, Grants and
/// Revoke line for line as H7 does.
const PLUGINS_CONFORMANCE: &str = include_str!("plugins_conformance.luau");

#[test]
fn the_plugins_mock_answers_the_conformance_script_as_h7_does() {
    let dir = plugin(
        "plugins = { version = \"^2.0\", scopes = [\"manage\"], why = \"x\" }\n\
         log = \"^2.0\"\ntasks = \"^2.0\"\ninput = \"^2.0\"\n\n\
         [commands.confstep]\ndescription = \"confstep\"",
        PLUGINS_CONFORMANCE,
        r#"
it("answers as H7 does", function()
    local h = H7Test.new()
    h.Plugins:Set({ { Name = "target", State = "lazy" } })
    local function f(over)
        local field = { Advanced = false, IsSet = false, Optional = false, Folder = false }
        for k, v in over do
            field[k] = v
        end
        field.Title = field.Title or field.Key
        return field
    end
    h.Plugins:SetSettings("target", {
        Rev = "r1",
        Fields = {
            f({ Key = "count", Type = "bool", Title = "Count", Default = true }),
            f({
                Key = "mode",
                Type = "enum",
                Choices = { { Value = "fast", Label = "fast" }, { Value = "full", Label = "full" } },
                Default = "fast",
                Value = "full",
                IsSet = true,
            }),
            f({ Key = "remote", Type = "string", Default = "origin", Optional = true }),
            f({ Key = "tags", Type = "list", Item = { Type = "string" }, Unique = false, Optional = true }),
            f({ Key = "token", Type = "secret", Optional = true }),
        },
    })
    h.Plugins:SetKeys("target", {
        { Action = "target.panel", Keys = { "ctrl+g" }, Mode = "global", Desc = "panel", Source = "default", Conflicts = {} },
    })
    h.Plugins:SetGrants("target", {
        { Rule = "mcp__h7__target_status", Tool = "status", Scope = "global" },
        { Rule = "mcp__h7__target_log", Tool = "log", Scope = "global" },
    })
    local w = h:Window()
    h:Start()
    for _ = 1, 40 do
        w:Command("/confstep")
    end
    expect(h.Logs[#h.Logs]):toBe("info: conformance passed")
end)
"#,
    );
    all_pass(&run(dir.path()));
}
