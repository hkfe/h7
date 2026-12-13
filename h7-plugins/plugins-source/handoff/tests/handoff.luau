-- The fake backend echoes what it is sent, so the agent's "summary" is the plugin's request.

local function wait_notice(s, pattern)
    return t.wait_for(function()
        for _, text in t.notices(s) do
            if string.find(text, pattern) then
                return text
            end
        end
        return nil
    end, 15000)
end

local function run(s, name, args)
    local before = #t.notices(s)
    t.command(s, name, args)
    return t.wait_for(function()
        local notices = t.notices(s)
        return if #notices > before then notices[#notices] else nil
    end)
end

t.test("handoff asks the agent, starts a session and gives it the summary", function()
    local s = t.session()
    t.eq(run(s, "handoff", "last"), "[handoff] no handoff from this session yet")
    t.command(s, "handoff", "carry on with the parser")
    local done = wait_notice(s, "^%[handoff%] handed off to session ")
    t.ok(string.find(done, "%(fake"), done)
    -- The request went to the agent as an AgentTunnel ask from the plugin.
    local asked = false
    for _, e in t.events(s) do
        if e.type == "tunnel" and e.dir == "in" and e.envelope.kind == "ask" and e.envelope.from == "plugin:handoff" then
            local body = e.envelope.body
            asked = string.find(body, "This session is being handed off", 1, true) ~= nil
                and string.find(body, "carry on with the parser", 1, true) ~= nil
        end
    end
    t.ok(asked, "the request is an ask that carries the note")
    -- The note is the new session's first message, so the summary went with it.
    t.ok(t.wait_for(function()
        local text = run(s, "handoff", "last")
        return string.find(text, "its first message carried the summary", 1, true)
    end, 10000))
end)

t.test("without a note the summary waits for the first message", function()
    local s = t.session()
    t.command(s, "handoff", "")
    wait_notice(s, "^%[handoff%] handed off to session ")
    t.ok(string.find(run(s, "handoff", "last"), "the summary waits for its first message", 1, true))
end)

t.test("quick hands off a digest without asking", function()
    local s = t.session()
    t.turn(s, "remember the parser")
    local before = 0
    for _, e in t.events(s) do
        if e.type == "user_message" then
            before += 1
        end
    end
    t.command(s, "handoff", "--quick next step")
    wait_notice(s, "^%[handoff%] handed off to session ")
    local after = 0
    for _, e in t.events(s) do
        if e.type == "user_message" then
            after += 1
        end
    end
    t.eq(after, before, "the agent was not asked")
    t.ok(t.wait_for(function()
        return string.find(run(s, "handoff", "last"), "carried the digest", 1, true)
    end, 10000))
end)

t.test("bad options are refused", function()
    local s = t.session()
    t.fails(function()
        t.command(s, "handoff", "--frobnicate")
    end, "command_failed")
    t.fails(function()
        t.command(s, "handoff", "--to")
    end, "command_failed")
end)

t.test("an unknown backend fails with a notice", function()
    local s = t.session()
    t.command(s, "handoff", "--quick --to nosuch")
    t.ok(wait_notice(s, "^%[handoff%] handoff failed: "))
end)
