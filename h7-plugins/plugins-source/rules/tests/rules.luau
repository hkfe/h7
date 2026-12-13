-- Each t.session() runs in its own empty temporary folder: a project with no rule files.

local function run(s, name, args)
    local before = #t.notices(s)
    t.command(s, name, args)
    return t.wait_for(function()
        local notices = t.notices(s)
        return if #notices > before then notices[#notices] else nil
    end)
end

local function contexts(events)
    local out = {}
    for _, e in events do
        if e.type == "context" then
            table.insert(out, e.text)
        end
    end
    return out
end

t.test("an added rule goes with the next message, once", function()
    local s = t.session()
    t.eq(#contexts(t.events(s)), 0, "no rules, nothing attached")
    t.eq(run(s, "rules", "add answer in British English"), "[rules] rule 1 added; sessions in this project get it with their next message")
    local got = contexts(t.turn(s, "next"))
    t.eq(#got, 1)
    t.ok(string.find(got[1], "^%[rules plugin%] The rules for this project%."), got[1])
    t.ok(string.find(got[1], "## From added with /rules add\n\n1. answer in British English", 1, true), got[1])
    t.eq(#contexts(t.turn(s, "again")), 0)
end)

t.test("show, remove and the notice when rules go away", function()
    local s = t.session()
    run(s, "rules", "add one")
    run(s, "rules", "add two")
    t.turn(s, "sync")
    t.ok(string.find(run(s, "rules", ""), "1. one\n2. two", 1, true))
    t.eq(run(s, "rules", "rm 1"), "[rules] rule 1 removed")
    t.ok(string.find(run(s, "rules", ""), "1. two", 1, true))
    local got = contexts(t.turn(s, "next"))
    t.ok(string.find(got[1], "The rules for this project changed", 1, true), got[1])
    t.ok(string.find(got[1], "1. two", 1, true))
    run(s, "rules", "rm 1")
    got = contexts(t.turn(s, "next"))
    t.ok(string.find(got[1], "no longer has rules", 1, true), got[1])
    t.eq(run(s, "rules", ""), "[rules] no rules for this project: /rules add <text>, or write .h7/rules.md")
end)

t.test("send gives the rules again", function()
    local s = t.session()
    run(s, "rules", "add keep commits small")
    t.turn(s, "sync")
    t.eq(run(s, "rules", "send"), "[rules] the rules go with your next message")
    local got = contexts(t.turn(s, "next"))
    t.eq(#got, 1)
    t.ok(string.find(got[1], "^%[rules plugin%] The rules for this project%."), got[1])
end)

t.test("bad input is refused", function()
    local s = t.session()
    t.fails(function()
        t.command(s, "rules", "add")
    end, "command_failed")
    t.fails(function()
        t.command(s, "rules", "rm 3")
    end, "command_failed")
    t.fails(function()
        t.command(s, "rules", "frob")
    end, "command_failed")
end)
