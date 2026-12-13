-- Saved snippets live in global memory, shared by every test of this file: each test uses its own names.

local function run(s, name, args)
    local before = #t.notices(s)
    t.command(s, name, args)
    return t.wait_for(function()
        local notices = t.notices(s)
        return if #notices > before then notices[#notices] else nil
    end)
end

local function last_user_message(s)
    return t.wait_for(function()
        local found = nil
        for _, e in t.events(s) do
            if e.type == "user_message" then
                found = e.text
            end
        end
        return if found ~= "hello" then found else nil
    end)
end

t.test("save a snippet and send it with input", function()
    local s = t.session()
    t.eq(run(s, "s", "new review Review this, correctness first: {{input}}"), "[snippets] saved review (takes input: /s review <input>)")
    t.command(s, "s", "review the parser changes")
    t.eq(last_user_message(s), "Review this, correctness first: the parser changes")
end)

t.test("a snippet that takes input refuses to go without it", function()
    local s = t.session()
    run(s, "s", "new explain Explain {{input}} simply")
    t.fails(function()
        t.command(s, "s", "explain")
    end, "command_failed")
end)

t.test("names complete, with the subcommands", function()
    local s = t.session()
    run(s, "s", "new zeta-one Z")
    run(s, "s", "new zeta-two Z")
    t.eq(t.complete(s, "s", "zeta"), { "zeta-one", "zeta-two" })
    t.eq(t.complete(s, "s", "sh"), { "show" })
end)

t.test("ls, show and rm", function()
    local s = t.session()
    run(s, "s", "new tidy Tidy up the code you just wrote")
    t.ok(string.find(run(s, "s", "ls"), "tidy  (saved)  Tidy up the code you just wrote", 1, true))
    t.eq(run(s, "s", "show tidy"), "[snippets] tidy (saved):\nTidy up the code you just wrote")
    t.eq(run(s, "s", "rm tidy"), "[snippets] removed tidy")
    t.fails(function()
        t.command(s, "s", "tidy")
    end, "command_failed")
end)

t.test("variables outside a repository and unknown ones", function()
    local s = t.session()
    run(s, "s", "new where On {{branch}} with {{diff}}; {{unknown}} stays")
    t.command(s, "s", "where")
    t.eq(last_user_message(s), "On (not a git repository) with (not a git repository); {{unknown}} stays")
end)

t.test("a file outside the project or missing is refused", function()
    local s = t.session()
    run(s, "s", "new readme Read {{file:missing.txt}}")
    t.fails(function()
        t.command(s, "s", "readme")
    end, "command_failed")
    run(s, "s", "new sel Fix {{selection}}")
    t.fails(function()
        t.command(s, "s", "sel")
    end, "command_failed")
end)

t.test("bad names are refused", function()
    local s = t.session()
    t.fails(function()
        t.command(s, "s", "new Bad! text")
    end, "command_failed")
    t.fails(function()
        t.command(s, "s", "new ls text")
    end, "command_failed")
    t.fails(function()
        t.command(s, "s", "new onlyname")
    end, "command_failed")
end)
