-- What /review checks before it starts a reviewer. The reviews themselves need a git repository
-- and are tested in crates/h7-plugin/tests/first_party_review.rs.

local function refused(s, args, needle)
    local e = t.fails(function()
        t.command(s, "review", args)
    end)
    t.ok(string.find(e.message, needle, 1, true), "/review " .. args .. ": " .. tostring(e.message))
end

t.test("options are checked first", function()
    local s = t.session()
    refused(s, "--loop 0", "--loop takes 1 to 10 rounds")
    refused(s, "--loop 11", "--loop takes 1 to 10 rounds")
    refused(s, "--base", "--base needs")
    refused(s, "--backend", "--backend needs")
    refused(s, "--wild", "unknown option --wild")
end)

t.test("outside a repository there is nothing to review", function()
    local s = t.session()
    refused(s, "", "not a git repository")
    refused(s, "--loop", "not a git repository")
    refused(s, "--base main", "no commit named main")
end)

t.test("stop, send and reset with no review", function()
    local s = t.session()
    t.command(s, "review", "stop")
    t.wait_for(function()
        local n = t.notices(s)
        return n[#n] == "[review] no review is running for this session"
    end)
    refused(s, "send", "no findings to send")
    t.command(s, "review", "reset")
    t.wait_for(function()
        local n = t.notices(s)
        return n[#n] == "[review] closed 0 reviewer sessions"
    end)
end)
