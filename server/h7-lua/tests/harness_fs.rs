//! The test harness's Fs (`h7 plugin test`): an in-memory file tree with
//! the host's rules, and H7Test:Grant and H7Test:Deny.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::TestResult;
use h7_lua::harness::{self, Options};

fn all_pass(tests: &[TestResult]) {
    assert!(!tests.is_empty(), "no test ran");
    let failed: Vec<_> = tests
        .iter()
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}

/// A plugin folder named probe with these services, code and spec.
fn plugin(services: &str, init: &str, spec: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        format!("schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\n{services}\n"),
    )
    .unwrap();
    fs::write(root.join("src/init.luau"), init).unwrap();
    fs::write(root.join("tests/probe.spec.luau"), spec).unwrap();
    dir
}

fn run(dir: &Path) -> Vec<TestResult> {
    harness::run(dir, &Options::default()).unwrap()
}

const FS: &str = "fs = { version = \"^2.0\", read = [\"$workspace\", \"$data\", \"$home\"], \
                  write = [\"$workspace\", \"$data\"] }\nlog = \"^2.0\"";

#[test]
fn fs_reads_and_writes_an_in_memory_tree_with_the_hosts_rules() {
    let dir = plugin(
        FS,
        r#"
local Fs = h7:GetService("Fs")
local Log = h7:GetService("Log")
local function show(x)
    return if x == nil then "nil" else tostring(x)
end
local function wrote(what, path)
    local ok, err = Fs:Write(path, "x")
    Log:Info(what .. " " .. tostring(ok) .. " " .. (if err then err.code else "-"))
end
Log:Info("join " .. Fs:Join("/a", "b") .. " " .. Fs:Join("/a/", "/c") .. " " .. Fs:Join("a", "b"))
Log:Info("parent " .. show(Fs:Parent("/a/b")) .. " " .. show(Fs:Parent("/a")) .. " "
    .. show(Fs:Parent("/")) .. " " .. show(Fs:Parent("a")) .. " " .. show(Fs:Parent("/a/b/")))
Log:Info("read " .. show(Fs:Read("/w/repo/a.txt")))
Log:Info("read outside " .. show(Fs:Read("/etc/passwd")))
Log:Info("read relative " .. show(Fs:Read("a.txt")))
Log:Info("read workspace token " .. show(Fs:Read("$workspace/a.txt")))
Log:Info("exists " .. tostring(Fs:Exists("/w/repo")) .. " " .. tostring(Fs:Exists("/w/repo/src/m.luau"))
    .. " " .. tostring(Fs:Exists("/w/repo/nope")) .. " " .. tostring(Fs:Exists("/etc")))
Log:Info("read big " .. show(Fs:Read("/w/repo/big.txt")))
Log:Info("read bin " .. show(Fs:Read("/w/repo/bin")))
local names = {}
for _, e in Fs:List("/w/repo") or {} do
    table.insert(names, e.Name .. (if e.Dir then "/" else "") .. e.Size)
end
Log:Info("list " .. table.concat(names, " "))
Log:Info("list file " .. show(Fs:List("/w/repo/a.txt")))
wrote("write data", "$data/cache/x.json")
Log:Info("read data " .. show(Fs:Read("$data/cache/x.json")))
wrote("write repo", "/w/repo/out/new.txt")
wrote("write git", "/w/repo/.git/config")
wrote("write claude", "/w/repo/.Claude/settings.json")
wrote("write mcp", "/w/repo/.mcp.json")
wrote("write outside", "/elsewhere/x")
wrote("write home", "$home/notes.txt")
wrote("write relative", "x.txt")
wrote("write over folder", "/w/repo/src")
Log:Info("read notes " .. show(Fs:Read("$home/notes.txt")))
Log:Info("read claude " .. show(Fs:Read("$home/.claude/.credentials.json")))
Log:Info("read h7 " .. show(Fs:Read("$home/.h7/secrets.toml")))
Log:Info("read other plugin " .. show(Fs:Read("$home/.h7/plugin-data/other/files/x")))
"#,
        r#"
it("reads and writes the in-memory tree with the host's rules", function()
    local h = H7Test.new()
    h:Session({ Cwd = "/w/repo" })
    h.Fs:SetFile("/w/repo/a.txt", "hello")
    h.Fs:SetFile("/w/repo/src/m.luau", "x")
    h.Fs:SetFile("/w/repo/big.txt", string.rep("x", 1024 * 1024 + 1))
    h.Fs:SetFile("/w/repo/bin", "\255")
    h.Fs:SetFile("/etc/passwd", "root")
    h.Fs:SetFile("$home/notes.txt", "n")
    h.Fs:SetFile("$home/.claude/.credentials.json", "T")
    h.Fs:SetFile("$home/.h7/secrets.toml", "S")
    h.Fs:SetFile("$home/.h7/plugin-data/other/files/x", "theirs")
    h:Start()
    expect(h.Logs):toEqual({
        "info: join /a/b /c a/b",
        "info: parent /a / nil nil /a",
        "info: read hello",
        "info: read outside nil",
        "info: read relative nil",
        "info: read workspace token nil",
        "info: exists true true false false",
        "info: read big nil",
        "info: read bin nil",
        "info: list a.txt5 big.txt1048577 bin1 src/0",
        "info: list file nil",
        "info: write data true -",
        "info: read data x",
        "info: write repo true -",
        "info: write git false h7/fs_denied",
        "info: write claude false h7/fs_denied",
        "info: write mcp false h7/fs_denied",
        "info: write outside false h7/fs_denied",
        "info: write home false h7/fs_denied",
        "info: write relative false h7/bad_argument",
        "info: write over folder false h7/fs_failed",
        "info: read notes n",
        "info: read claude nil",
        "info: read h7 nil",
        "info: read other plugin nil",
    })
    expect(h.Fs:File("$data/cache/x.json")):toBe("x")
    expect(h.Fs:File("/home/tester/.h7/plugin-data/probe/files/cache/x.json")):toBe("x")
    expect(h.Fs:File("/w/repo/out/new.txt")):toBe("x")
    expect(h.Fs:File("/w/repo/.git/config")):toBeNil()
    expect(h.Fs:File("$home/notes.txt")):toBe("n")
end)

it("finds no workspace without a live thread", function()
    local h = H7Test.new()
    h.Fs:SetFile("/w/repo/a.txt", "hello")
    h:Start()
    expect(h.Logs[3]):toBe("info: read nil")
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn deny_leaves_a_service_out_as_h7_does_and_grant_takes_it_back() {
    let dir = plugin(
        FS,
        "local Fs = h7:GetService(\"Fs\")\nh7:GetService(\"Log\"):Info(\"loaded\")\n",
        r#"
it("a declined parameter leaves the whole service out", function()
    local h = H7Test.new()
    h:Deny("fs.write")
    expect(function() h:Start() end):toThrow("h7/service_undeclared")
end)

it("a declined service is left out", function()
    local h = H7Test.new()
    h:Deny("fs")
    expect(function() h:Start() end):toThrow("h7/service_undeclared")
end)

it("grant takes a denial back", function()
    local h = H7Test.new()
    h:Deny("fs.read")
    h:Deny("fs.write")
    h:Grant("fs")
    h:Start()
    expect(h.Logs):toEqual({ "info: loaded" })
end)

it("grant of one parameter keeps the other declined", function()
    local h = H7Test.new()
    h:Deny("fs.read")
    h:Deny("fs.write")
    h:Grant("fs.read")
    expect(function() h:Start() end):toThrow("h7/service_undeclared")
end)

it("an item plugin.toml does not declare raises", function()
    local h = H7Test.new()
    expect(function() h:Deny("net") end):toThrow("not declared")
    expect(function() h:Deny("fs.hosts") end):toThrow("not declared")
    expect(function() h:Grant("fs.version") end):toThrow("not declared")
end)
"#,
    );
    all_pass(&run(dir.path()));
}

#[test]
fn deny_of_a_named_scope_says_the_harness_does_not_check_it() {
    let dir = plugin(
        "sessions = { version = \"^2.0\", scopes = [\"bypass\"] }",
        "",
        r#"
it("raises", function()
    local h = H7Test.new()
    expect(function() h:Deny("sessions.bypass") end):toThrow("do not check named scopes")
    h:Grant("sessions.bypass")
    h:Start()
end)
"#,
    );
    all_pass(&run(dir.path()));
}
