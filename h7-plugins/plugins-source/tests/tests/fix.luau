-- `h7 plugin test h7-plugins/plugins-source/tests --yes`: /test fix and AgentTunnel. The parser and
-- real cargo runs are tested in crates/h7-plugin/tests/first_party.rs.

local function last_notice(s)
    local n = t.notices(s)
    return n[#n]
end

t.test("/test fix with nothing to fix says so", function()
    local s = t.session()
    t.command(s, "test", "fix")
    t.wait_for(function()
        return last_notice(s) == "[tests] no test run yet in this session; /test runs them"
    end)
end)

t.test("/test fix sends the failures over the tunnel, from the plugin", function()
    local s = t.session()
    t.command(s, "test", "use python -c \"print('boom'); raise SystemExit(3)\"")
    t.command(s, "test", "")
    t.wait_for(function()
        local n = last_notice(s)
        return n ~= nil and string.find(n, "✗", 1, true) ~= nil
    end, 60000)
    t.command(s, "test", "fix")
    local envelope
    t.wait_for(function()
        for _, e in t.events(s) do
            if e.type == "tunnel" and e.dir == "in" and e.envelope.from == "plugin:tests" then
                envelope = e.envelope
                return true
            end
        end
        return false
    end)
    t.eq(envelope.kind, "tell")
    t.ok(string.find(envelope.subject, "test failures: python", 1, true), envelope.subject)
    t.ok(string.find(envelope.body, "The last test run failed", 1, true), envelope.body)
    t.ok(string.find(envelope.body, "boom", 1, true), envelope.body)
end)
