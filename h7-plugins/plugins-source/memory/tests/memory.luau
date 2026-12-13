-- Each t.session() runs in its own temporary folder, so each test has a project of its own.

local function contexts(events)
    local out = {}
    for _, e in events do
        if e.type == "context" then
            table.insert(out, e.text)
        end
    end
    return out
end

-- Runs a command and returns the notice it leaves (notices arrive a moment after the command).
local function run(s, name, args)
    local before = #t.notices(s)
    t.command(s, name, args)
    return t.wait_for(function()
        local notices = t.notices(s)
        return if #notices > before then notices[#notices] else nil
    end)
end

t.test("remember, then the next message carries the note", function()
    local s = t.session()
    t.eq(run(s, "remember", "tests need RUST_TEST_THREADS=3 #ci"), "[memory] note #1 saved")
    local got = contexts(t.turn(s, "next"))
    t.eq(#got, 1)
    t.ok(string.find(got[1], "New project notes", 1, true))
    t.ok(string.find(got[1], "#1: tests need RUST_TEST_THREADS=3 #ci  [ci]", 1, true), got[1])
    -- Given once only.
    t.eq(#contexts(t.turn(s, "again")), 0)
end)

t.test("a note the agent adds is not given back to its own session", function()
    local s = t.session()
    local events = t.turn(s, 'call note_add {"text":"use tabs","tags":["Style"]}', { approve = true })
    local reply = ""
    for _, e in events do
        if e.type == "tool_result" then
            reply = e.output
        end
    end
    local saved = h7.json.decode(reply).saved
    t.eq(saved.id, 1)
    t.eq(saved.tags, { "style" })
    t.eq(saved.by, "agent")
    t.eq(#contexts(t.turn(s, "next")), 0)
end)

t.test("search matches every word in text or tags", function()
    local s = t.session()
    t.command(s, "remember", "deploys go through staging #release")
    t.command(s, "remember", "the parser rejects tabs")
    t.command(s, "remember", "! never force-push master #release")
    -- The new notes go with the next message; the fake reads a tool call only from a bare one.
    t.turn(s, "sync")
    local function search(query)
        local events = t.turn(s, "call note_search " .. h7.json.encode({ query = query }), { approve = true })
        for _, e in events do
            if e.type == "tool_result" then
                return h7.json.decode(e.output).notes
            end
        end
        return nil
    end
    local hits = search("release")
    t.eq(#hits, 2)
    t.eq(hits[1].id, 3) -- pinned first
    t.eq(hits[1].pinned, true)
    t.eq(#search("parser tabs"), 1)
    t.eq(#search("parser release"), 0)
    t.eq(#search(""), 3)
end)

t.test("forget, pin and find", function()
    local s = t.session()
    t.command(s, "remember", "one")
    t.command(s, "remember", "two")
    t.eq(run(s, "notes", "pin 2"), "[memory] note #2 pinned")
    t.eq(run(s, "notes", "find tw"), "[memory] - #2 (pinned): two")
    t.eq(run(s, "forget", "#1"), "[memory] note #1 forgotten")
    t.fails(function()
        t.command(s, "forget", "1")
    end, "command_failed")
    t.fails(function()
        t.command(s, "forget", "x")
    end, "command_failed")
    t.eq(run(s, "notes", ""), "[memory] 1 note")
end)

t.test("notes send attaches every note to the next message", function()
    local s = t.session()
    t.command(s, "remember", "alpha")
    t.turn(s, "first") -- the new note goes with this one
    t.command(s, "notes", "send")
    local got = contexts(t.turn(s, "second"))
    t.eq(#got, 1)
    t.ok(string.find(got[1], "Project notes from the memory plugin", 1, true))
    t.ok(string.find(got[1], "#1: alpha", 1, true))
end)

t.test("bad input is refused", function()
    local s = t.session()
    t.fails(function()
        t.command(s, "remember", "   ")
    end, "command_failed")
    t.fails(function()
        t.command(s, "notes", "frobnicate")
    end, "command_failed")
    local events = t.turn(s, 'call note_add {"text":""}', { approve = true })
    local failed = false
    for _, e in events do
        if e.type == "tool_result" and e.is_error then
            failed = true
        end
    end
    t.ok(failed)
end)

t.test("a session's first message in an empty project carries nothing", function()
    local s = t.session()
    t.eq(#contexts(t.events(s)), 0)
    t.eq(#contexts(t.turn(s, "next")), 0)
end)
