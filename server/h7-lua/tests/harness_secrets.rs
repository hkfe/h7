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
