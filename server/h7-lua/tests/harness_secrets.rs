//! The test harness's Secrets mock refuses what the host refuses: a key
//! that is not one of the plugin's `secret = true` settings is a wrong
//! argument (services/secrets.rs), so a misspelled key fails
//! `h7 plugin test` instead of passing with nil.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::harness::{self, Options};

#[test]
fn secrets_get_refuses_a_key_that_is_not_a_secret_setting() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n\
         [services]\nsecrets = \"^2.0\"\nlog = \"^2.0\"\nsessions = \"^2.0\"\n\n\
         [settings.token]\ntype = \"string\"\nsecret = true\nhosts = [\"api.example.com\"]\n\n\
         [settings.greeting]\ntype = \"string\"\ndefault = \"hi\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/init.luau"),
        r#"
local Secrets = h7:GetService("Secrets")
local Log = h7:GetService("Log")
h7:GetService("Sessions").UserSent:Connect(function()
    for _, key in { "token", "tokne", "greeting", 7 } do
        local ok, got = pcall(function()
            return Secrets:Get(key)
        end)
        Log:Info(tostring(key) .. " " .. tostring(ok) .. " " .. tostring(got))
    end
end)
"#,
    )
    .unwrap();
    fs::write(
        root.join("tests/probe.spec.luau"),
        r#"
it("refuses keys that are not secret settings", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "go", From = "user", Attachments = 0 })
    expect(h.Logs[1]):toBe("info: token true nil")
    expect(h.Logs[2]):toContain("info: tokne false")
    expect(h.Logs[2]):toContain('h7/bad_argument: probe has no secret setting "tokne": declare it with secret = true in plugin.toml')
    expect(h.Logs[3]):toContain('h7/bad_argument: probe has no secret setting "greeting"')
    expect(h.Logs[4]):toContain('h7/bad_argument: probe has no secret setting "7"')
end)
"#,
    )
    .unwrap();
    let tests = harness::run(root, &Options::default()).unwrap();
    let failed: Vec<_> = (tests.iter())
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert_eq!(tests.len(), 1);
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}

/// `h:SetSecret` sets a secret setting's value: `Secrets:Get` then gives
/// a Secret (a userdata that prints its key, never its value), and Net
/// takes it as a header only as H7 does (services/net.rs, net.rs).
#[test]
fn a_set_secret_is_a_handle_net_sends_only_to_its_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n\
         [services]\nsecrets = \"^2.0\"\nlog = \"^2.0\"\nsessions = \"^2.0\"\n\
         net = { version = \"^2.0\", hosts = [\"api.example.com\", \"other.example.com\"] }\n\n\
         [settings.token]\ntype = \"string\"\nsecret = true\nhosts = [\"api.example.com\"]\n\n\
         [settings.loose]\ntype = \"string\"\nsecret = true\n\n\
         [settings.greeting]\ntype = \"string\"\ndefault = \"hi\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/init.luau"),
        r#"
local Secrets = h7:GetService("Secrets")
local Net = h7:GetService("Net")
local Log = h7:GetService("Log")
local function said(err)
    if type(err) == "table" then
        return tostring(err.code) .. " " .. tostring(err.message)
    end
    return (string.gsub(tostring(err), "^[^\n]-:%d+: ", ""))
end
local kept = nil
local function send(name, url, value)
    Net:Get(url, { Authorization = value }):Then(function(r, err)
        Log:Info(name .. " " .. (if r then tostring(r.Status) else said(err)))
    end)
end
h7:GetService("Sessions").UserSent:Connect(function()
    local token = Secrets:Get("token")
    Log:Info("token " .. typeof(token) .. " " .. tostring(token))
    if token == nil then
        return
    end
    kept = token
    local bearer = token:Format("Bearer {}")
    Log:Info("bearer " .. tostring(bearer))
    local ok, err = pcall(function() return token:Format("none") end)
    Log:Info("format " .. tostring(ok) .. " " .. said(err))
    send("own", "https://api.example.com/v1", bearer)
    send("other", "https://other.example.com/v1", bearer)
    send("loose", "https://api.example.com/v1", Secrets:Get("loose"))
    local forged = { Format = function() end }
    local fok, ferr = pcall(function() return Net:Get("https://api.example.com/v1", { Authorization = forged :: any }) end)
    Log:Info("forged " .. tostring(fok) .. " " .. said(ferr))
end)
h7:GetService("Sessions").TurnEnded:Connect(function()
    send("kept", "https://api.example.com/v1", kept)
end)
"#,
    )
    .unwrap();
    fs::write(
        root.join("tests/probe.spec.luau"),
        r#"
it("hands out a Secret and sends it only where H7 would", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    expect(function() h:SetSecret("greeting", "x") end):toThrow('probe has no secret setting "greeting"')
    h:SetSecret("token", "s3cret")
    h:SetSecret("loose", "v")
    h.Net:Stub("https://api.example.com/v1", { Status = 200, Body = "ok" })
    h.Net:Stub("https://other.example.com/v1", { Status = 200, Body = "ok" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "go", From = "user", Attachments = 0 })
    local logs = table.concat(h.Logs, "\n")
    expect(logs):toContain("info: token userdata Secret(token)")
    expect(logs):toContain("info: bearer Secret(token)")
    expect(logs):toContain('info: format false h7/bad_argument: Secret:Format takes a pattern with one {} for the value, such as "Bearer {}"')
    expect(logs):toContain("info: own 200")
    expect(logs):toContain("info: other h7/perm_denied the secret in the Authorization header may not go to https://other.example.com:443")
    expect(logs):toContain("info: loose h7/bad_argument header Authorization: the setting loose lists no hosts, so its value is never sent")
    expect(logs):toContain("info: forged false h7/bad_argument: header Authorization is a string or a Secret")
    expect(logs).never:toContain("s3cret")
    expect(tostring(h.Net.Calls[1].Headers.Authorization)):toBe("Secret(token)")
end)

it("gives nil for a secret not set, and Net refuses a Secret unset since", function()
    local h = H7Test.new()
    local s = h:Session({ Cwd = "/w" })
    h:Start()
    h:Fire("Sessions.UserSent", s, { Text = "go", From = "user", Attachments = 0 })
    expect(h.Logs[1]):toBe("info: token nil nil")
    h:SetSecret("token", "s3cret")
    h.Net:Stub("https://api.example.com/v1", { Status = 200, Body = "ok" })
    h.Net:Stub("https://other.example.com/v1", { Status = 200, Body = "ok" })
    h:Fire("Sessions.UserSent", s, { Text = "again", From = "user", Attachments = 0 })
    h:SetSecret("token", nil)
    h:Fire("Sessions.TurnEnded", s, {})
    expect(table.concat(h.Logs, "\n")):toContain("info: kept h7/bad_argument header Authorization: the secret token is not set")
end)
"#,
    )
    .unwrap();
    let tests = harness::run(root, &Options::default()).unwrap();
    let failed: Vec<_> = (tests.iter())
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert_eq!(tests.len(), 2);
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}
