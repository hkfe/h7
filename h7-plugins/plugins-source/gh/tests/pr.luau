-- `h7 plugin test h7-plugins/plugins-source/gh --yes`: no gh call and no network. The logic over
-- gh's JSON (lib/checks.luau) is tested in crates/h7-plugin/tests/first_party.rs.

t.test("/pr outside a git repository says so", function()
    local s = t.session()
    local e = t.fails(function()
        t.command(s, "pr")
    end)
    t.ok(string.find(e.message, "not in a git repository", 1, true), e.message)
end)

t.test("/pr takes only fix", function()
    local s = t.session()
    local e = t.fails(function()
        t.command(s, "pr", "merge")
    end)
    t.ok(string.find(e.message, "fix", 1, true), e.message)
end)
