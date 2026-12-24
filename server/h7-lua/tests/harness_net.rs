//! H7Test's Net mock keeps its NetMock contract (server/h7-api/types/
//! h7-test.d.luau) and refuses what the real host refuses, so a plugin's
//! tests do not pass where H7 would fail it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::harness::{self, Options};

const INIT: &str = r#"
local Net = h7:GetService("Net")
local Log = h7:GetService("Log")
local U = "https://api.example.com/"

-- A response's Status, Url, Body and x-a header; the code of a failed
-- Future; or "threw" and the code of a thrown error.
local function try(label, call, ...)
    local ok, future = pcall(call, Net, ...)
    if not ok then
        Log:Info(label .. " threw " .. (string.match(tostring(future), "h7/[%w_]+") or tostring(future)))
        return
    end
    local r, err = future:Await()
    if not r then
        Log:Info(label .. " " .. err.code)
        return
    end
    Log:Info(label .. " " .. r.Status .. " " .. tostring(r.Url) .. " [" .. r.Body .. "] " .. tostring(r.Headers["x-a"]))
end

try("get", Net.Get, U .. "a")
try("post", Net.Post, U .. "a", "x")
try("head", Net.Request, { Url = U .. "a", Method = "HEAD" })
try("put", Net.Request, { Url = U .. "a", Method = "PUT" })
try("moved", Net.Get, U .. "moved")
try("down", Net.Get, U .. "down")
try("unstubbed", Net.Get, U .. "none")
try("brew", Net.Request, { Url = U .. "a", Method = "BREW" })
try("timeout", Net.Request, { Url = U .. "a", TimeoutMs = -1 })
try("cap", Net.Request, { Url = U .. "a", MaxBytes = 0 })
try("small", Net.Request, { Url = U .. "a", MaxBytes = 2 })
try("header", Net.Get, U .. "a", { X = 1 })
try("body", Net.Post, U .. "a", 5)
try("nourl", Net.Request, {})
"#;

const SPEC: &str = r#"
it("answers by method and url, as H7 would", function()
    local h = H7Test.new()
    local U = "https://api.example.com/"
    h.Net:Stub(U .. "a", { Status = 200, Body = "body", Headers = { ["X-A"] = "1" } }, "GET")
    h.Net:Stub(U .. "a", { Status = 201, Body = "made" }, "POST")
    h.Net:Stub(U .. "a", { Status = 200, Body = "body" }, "HEAD")
    h.Net:Stub(U .. "moved", { Status = 200, Body = "", Url = U .. "final" })
    h.Net:Stub(U .. "down", { code = "h7/net_timeout", message = "slow" })
    h:Start()
    expect(h.Logs):toEqual({
        "info: get 200 https://api.example.com/a [body] 1",
        "info: post 201 https://api.example.com/a [made] nil",
        "info: head 200 https://api.example.com/a [] nil",
        "info: put h7/net_failed",
        "info: moved 200 https://api.example.com/final [] nil",
        "info: down h7/net_timeout",
        "info: unstubbed h7/net_failed",
        "info: brew threw h7/bad_argument",
        "info: timeout h7/bad_argument",
        "info: cap h7/bad_argument",
        "info: small h7/net_too_large",
        "info: header threw h7/bad_argument",
        "info: body threw h7/bad_argument",
        "info: nourl threw h7/bad_argument",
    })
    expect(#h.Net.Calls):toBe(10)
end)
"#;

#[test]
fn the_net_mock_keeps_its_contract() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\n\
         net = { version = \"^2.0\", hosts = [\"api.example.com\"] }\nlog = \"^2.0\"\n",
    )
    .unwrap();
    fs::write(root.join("src/init.luau"), INIT).unwrap();
    fs::write(root.join("tests/probe.spec.luau"), SPEC).unwrap();
    let tests = harness::run(root, &Options::default()).unwrap();
    let failed: Vec<_> = (tests.iter())
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert!(!tests.is_empty());
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}
