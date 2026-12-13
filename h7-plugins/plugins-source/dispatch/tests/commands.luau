-- What /dispatch checks before it starts anything. The dispatches themselves (worktree, fixer,
-- reviewer loop, PR, cleanup) need a git repository and a stub gh, and are tested in
-- crates/h7-plugin/tests/first_party_dispatch.rs.

local function last_notice(s)
    local n = t.notices(s)
    return n[#n]
end

local function refused(s, args, needle)
    local e = t.fails(function()
        t.command(s, "dispatch", args)
    end)
    t.ok(string.find(e.message, needle, 1, true), "/dispatch " .. args .. ": " .. tostring(e.message))
end

t.test("outside a repository nothing is dispatched", function()
    local s = t.session()
    refused(s, "the login button does nothing", "not a git repository")
    refused(s, "#12", "not a git repository")
    -- An issue URL names its repository, so it needs no folder (and is tested with a stub gh in
    -- first_party_dispatch.rs).
end)

t.test("cancel needs a known dispatch number", function()
    local s = t.session()
    refused(s, "cancel D7", "not a git repository")
end)

t.test("with no dispatches, the list says how to start one", function()
    local s = t.session()
    t.command(s, "dispatch", "")
    t.wait_for(function()
        return last_notice(s) == "[dispatch] no dispatches yet; /dispatch <issue> starts one"
    end)
    t.command(s, "dispatch", "list")
    t.wait_for(function()
        local n = t.notices(s)
        return #n >= 2 and n[#n] == "[dispatch] no dispatches yet; /dispatch <issue> starts one"
    end)
end)
