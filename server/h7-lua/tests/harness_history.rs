//! The test harness's History (`h7 plugin test`): Scan and Read over the
//! chats a spec sets, with the host's paging, limits, errors and scope
//! checks (services/history.rs), and H7Test:Deny of a named scope.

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

fn services(scopes: &str) -> String {
    format!(
        "history = {{ version = \"^2.0\", scopes = [{scopes}], why = \"x\" }}\n\
         sessions = {{ version = \"^2.0\", scopes = [\"read\"] }}\nlog = \"^2.0\""
    )
}

/// Each message a thread sends runs one History call and logs what came
/// back: "scan" pages through every batch, "read <id> [limit]" reads,
/// "usage [since]" counts Usage's rows.
const PROBE: &str = r#"
local History = h7:GetService("History")
local Log = h7:GetService("Log")
local function code(err)
    return string.match(tostring(if type(err) == "table" then err.code .. ": " .. err.message else err), "h7/.*$")
end
h7:GetService("Sessions").UserSent:Connect(function(_, m)
    local ok, err = pcall(function()
        local since = string.match(m.Text, "^usage ?(%S*)$")
        if since ~= nil then
            local opts = if since == "" then nil else { SinceMs = tonumber(since) or since }
            Log:Info("usage " .. #History:Usage(opts):Await())
            return
        end
        if m.Text == "scan" then
            local cursor = nil
            repeat
                local batch = History:Scan(cursor):Await()
                local c = batch.Chats
                Log:Info("batch " .. #c .. " " .. c[1].ChatId .. " " .. c[#c].ChatId .. " "
                    .. c[#c].Backend .. " " .. (if batch.Cursor then "more" else "done"))
                cursor = batch.Cursor
            until cursor == nil
            return
        end
        local id, limit = string.match(m.Text, "^read (%S+) ?(%S*)$")
        local entries, failure = History:Read(id, tonumber(limit)):Await()
        if failure then
            Log:Info("read " .. code(failure))
            return
        end
        local texts = {}
        for _, e in entries do
            table.insert(texts, e.Text)
        end
        Log:Info("read " .. #entries .. ":" .. table.concat(texts, ","))
    end)
    if not ok then
        Log:Info("raised " .. code(err))
    end
end)
"#;

const SAY: &str = r#"
local function say(h, s, text)
    h:Fire("Sessions.UserSent", s, { Text = text, From = "user", Attachments = 0 })
end
"#;

#[test]
fn scan_pages_by_backend_then_chat_id_and_read_keeps_the_newest() {
    let spec = format!(
        "{SAY}{}",
        r#"
it("scans 200 a batch, sorted by backend then chat id", function()
    local h = H7Test.new()
    local chats = { { ChatId = "x1", Backend = "codex" } }
    for n = 204, 0, -1 do
        table.insert(chats, { ChatId = string.format("c%03d", n), Title = "t" })
    end
    -- The same chat twice is listed once.
    table.insert(chats, { ChatId = "c007" })
    h.History:SetChats(chats)
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    say(h, s, "scan")
    expect(h.Logs):toEqual({
        "info: batch 200 c000 c199 claude more",
        "info: batch 6 c200 x1 codex done",
    })
    expect(h.History.Calls):toEqual({ "Scan", "Scan" })
end)

it("reads the newest entries, oldest first, with the host's errors", function()
    local h = H7Test.new()
    h.History:SetChats({ { ChatId = "empty" } })
    h.History:SetEntries("c1", {
        { Type = "user", Id = "1", Text = "a" },
        { Type = "text", Id = "2", Text = "b" },
        { Type = "text", Id = "3", Text = "c" },
    })
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    say(h, s, "read c1")
    say(h, s, "read c1 2")
    say(h, s, "read c1 2.5")
    say(h, s, "read empty")
    say(h, s, "read nope")
    say(h, s, "read c1 0")
    expect(h.Logs):toEqual({
        "info: read 3:a,b,c",
        "info: read 2:b,c",
        "info: read 2:b,c",
        "info: read 0:",
        "info: read h7/not_found: no stored chat nope",
        "info: raised h7/bad_argument: History:Read: limit is a number, 1 or more",
    })
    expect(h.History.Calls):toEqual({ "Read", "Read", "Read", "Read", "Read" })
end)

it("usage takes SinceMs in Unix ms, as H7 checks it", function()
    local h = H7Test.new()
    h.History:SetUsage({
        { Day = "2026-12-01", Model = "m", Backend = "claude", InputTokens = 1, OutputTokens = 1,
          CacheCreationTokens = 0, CacheReadTokens = 0, AtMs = 1 },
        { Day = "2026-12-02", Model = "m", Backend = "claude", InputTokens = 1, OutputTokens = 1,
          CacheCreationTokens = 0, CacheReadTokens = 0, AtMs = 10 },
    })
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    say(h, s, "usage")
    say(h, s, "usage 5")
    say(h, s, "usage soon")
    say(h, s, "usage -1")
    expect(h.Logs):toEqual({
        "info: usage 2",
        "info: usage 1",
        "info: raised h7/bad_argument: History:Usage: SinceMs is a time in Unix milliseconds",
        "info: raised h7/bad_argument: History:Usage: SinceMs is a time in Unix milliseconds",
    })
    expect(h.History.Calls):toEqual({ "Usage", "Usage" })
end)

it("raises for a chat with no id", function()
    local h = H7Test.new()
    expect(function()
        h.History:SetChats({ { Title = "x" } })
    end):toThrow("has no ChatId")
end)
"#
    );
    let dir = plugin(&services("\"read\""), PROBE, &spec);
    all_pass(&run(dir.path()));
}

#[test]
fn scan_and_read_need_the_read_scope_as_in_h7() {
    // The message Grant::require gives in H7.
    let refused = "info: raised h7/scope_denied: probe needs the read scope of History: \
                   add it to [services] history in plugin.toml";
    let spec = format!(
        "{SAY}{}",
        r#"
it("refuses Scan and Read with only usage", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    say(h, s, "scan")
    say(h, s, "read c1")
    say(h, s, "usage")
    expect(h.Logs):toEqual({ "REFUSED", "REFUSED", "info: usage 0" })
    expect(h.History.Calls):toEqual({ "Usage" })
end)

it("a declined usage scope refuses Usage", function()
    local h = H7Test.new()
    h:Deny("history.usage")
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    say(h, s, "usage")
    expect(h.Logs):toEqual({
        "info: raised h7/scope_denied: probe needs the usage scope of History: add it to [services] history in plugin.toml",
    })
end)
"#
        .replace("REFUSED", refused)
    );
    let dir = plugin(&services("\"usage\""), PROBE, &spec);
    all_pass(&run(dir.path()));

    let spec = format!(
        "{SAY}{}",
        r#"
it("a declined scope keeps the service and refuses what needs it", function()
    local h = H7Test.new()
    h.History:SetEntries("c1", { { Type = "user", Id = "1", Text = "a" } })
    h:Deny("history.read")
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    say(h, s, "read c1")
    h:Grant("history.read")
    say(h, s, "read c1")
    h:Deny("history.read")
    h:Grant("history")
    say(h, s, "read c1")
    expect(h.Logs):toEqual({ "REFUSED", "info: read 1:a", "info: read 1:a" })
end)

it("usage stays with read declined when usage is declared too", function()
    local h = H7Test.new()
    h:Deny("history.read")
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    say(h, s, "usage")
    expect(h.Logs):toEqual({ "info: usage 0" })
end)

it("another service's scope still raises", function()
    local h = H7Test.new()
    expect(function()
        h:Deny("sessions.read")
    end):toThrow("do not check named scopes yet, except History's")
    expect(function()
        h:Deny("history.write")
    end):toThrow("not declared")
end)
"#
        .replace("REFUSED", refused)
    );
    let dir = plugin(&services("\"usage\", \"read\""), PROBE, &spec);
    all_pass(&run(dir.path()));
}
