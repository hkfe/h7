-- Self-test of the scrubber. init.luau runs it on every load (a failure stops the plugin from
-- loading, so a broken scrubber never files an issue) and /dispatch-selftest runs it on demand.
-- Returns the list of failures; empty means every case passed.

local ENV = {
    home = "C:\\Users\\alice",
    user = "alice",
    repos = { "C:\\Users\\alice\\src\\h7" },
}

-- { input, must = { substrings that must stay or appear }, gone = { substrings that must go } }
local CASES = {
    { "mail me at alice.smith+h7@example.com today", must = { "<email>", "today" }, gone = { "example.com", "smith" } },
    { "remote git@github.com:hkfe/h7.git", must = { "git@github.com:hkfe/h7.git" } },
    { "gh says ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789", must = { "<redacted>" }, gone = { "ghp_" } },
    { "Token: gho_16C7e42F292c6912E7710c838347Ae178B4a", gone = { "gho_16C7" } },
    { "used sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123 here", must = { "<redacted>", "here" }, gone = { "sk-ant" } },
    { "OPENAI_API_KEY=abc123def456 cargo run", must = { "OPENAI_API_KEY=<redacted>", "cargo run" }, gone = { "abc123def456" } },
    { "{\"password\": \"hunter2\"}", gone = { "hunter2" } },
    { "Authorization: Bearer abc.def.ghi", gone = { "abc.def" } },
    { "sha 0123456789abcdef0123456789abcdef01234567 broke", must = { "<redacted>", "broke" }, gone = { "0123456789abcdef" } },
    { "blob dGhpcyBpcyBhIHNlY3JldCBrZXkgdGhhdCBpcyBsb25n end", gone = { "dGhpcyBpcy" } },
    { "-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----", gone = { "MIIabc" } },
    { "log at C:\\Users\\alice\\AppData\\Local\\h7\\server.log", must = { "~\\AppData\\Local\\h7\\server.log" }, gone = { "alice" } },
    { "also C:/Users/Alice/.h7/config.toml", must = { "~/.h7/config.toml" }, gone = { "Alice" } },
    { "someone else C:\\Users\\bob\\x.txt", must = { "~\\x.txt" }, gone = { "bob" } },
    { "linux /home/carol/.config/h7 and mac /Users/dave/h7", must = { "~/.config/h7", "~/h7" }, gone = { "carol", "dave" } },
    { "panic at C:\\Users\\alice\\src\\h7\\crates\\h7\\src\\main.rs:10:5", must = { "<repo>/crates\\h7\\src\\main.rs:10:5" } },
    { "opened D:\\work\\secret-project\\notes.txt", must = { "<path>" }, gone = { "secret-project" } },
    { "read /etc/ssl/certs/ca.pem failed", must = { "<path>", "failed" }, gone = { "/etc/ssl" } },
    { "see https://github.com/hkfe/h7/issues/1 for more", must = { "https://github.com/hkfe/h7/issues/1" } },
    { "user alice ran it, then ALICE again; malice stays", must = { "<user> ran", "<user> again", "malice" } },
    { "session 457d0bcc-1234-4abc-9def-0123456789ab idle", must = { "457d0bcc-1234-4abc-9def-0123456789ab" } },
    { "and/or the model claude-sonnet-4 in crates/h7-plugin/src/api/sessions.rs", must = {
        "and/or", "claude-sonnet-4", "crates/h7-plugin/src/api/sessions.rs" } },
    { "The status line is empty when the model is unknown", must = { "The status line is empty when the model is unknown" } },
}

return function(scrub)
    local failures = {}
    for i, case in ipairs(CASES) do
        local out = scrub(case[1], ENV)
        for _, s in ipairs(case.must or {}) do
            if not string.find(out, s, 1, true) then
                table.insert(failures, string.format("case %d: %q lacks %q (got %q)", i, case[1], s, out))
            end
        end
        for _, s in ipairs(case.gone or {}) do
            if string.find(out, s, 1, true) then
                table.insert(failures, string.format("case %d: %q keeps %q (got %q)", i, case[1], s, out))
            end
        end
    end
    return failures, #CASES
end
