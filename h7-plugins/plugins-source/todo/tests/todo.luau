local function run(s, name, args)
    local before = #t.notices(s)
    t.command(s, name, args)
    return t.wait_for(function()
        local notices = t.notices(s)
        return if #notices > before then notices[#notices] else nil
    end)
end

local function tool(s, name, input)
    for _, e in t.turn(s, "call " .. name .. " " .. h7.json.encode(input), { approve = true }) do
        if e.type == "tool_result" then
            return e.output, e.is_error
        end
    end
    return nil, true
end

t.test("the agent writes its list and the user sees it", function()
    local s = t.session()
    t.eq(run(s, "todo", ""), "[todo] the todo list is empty")
    local out, failed = tool(s, "todo_write", { items = {
        { text = "read the parser", status = "done" },
        { text = "fix the tab bug", status = "in_progress" },
        { text = "add a test", status = "pending" },
    } })
    t.eq(failed, false)
    local reply = h7.json.decode(out)
    t.eq(reply.saved, 3)
    t.eq(reply.done, 1)
    t.eq(run(s, "todo", ""), "[todo] 1. ✓ read the parser\n2. ▸ fix the tab bug\n3. ○ add a test")
end)

t.test("the user's items reach the agent and survive its rewrites", function()
    local s = t.session()
    tool(s, "todo_write", { items = { { text = "step one", status = "in_progress" } } })
    t.eq(run(s, "todo", "add update the changelog"), "[todo] added; the agent hears about it with your next message")
    local told = nil
    for _, e in t.turn(s, "next") do
        if e.type == "context" then
            told = e.text
        end
    end
    t.ok(told and string.find(told, "- update the changelog", 1, true), told)
    -- The agent rewrites its list without the user's item: the item stays.
    local out = tool(s, "todo_write", { items = { { text = "step one", status = "done" } } })
    local items = h7.json.decode(out).items
    t.eq(#items, 2)
    t.eq(items[2].text, "update the changelog")
    t.eq(items[2].by, "user")
    -- Done by the agent, it goes.
    out = tool(s, "todo_write", { items = { { text = "step one", status = "done" }, { text = "update the changelog", status = "done" } } })
    t.eq(#h7.json.decode(out).items, 2)
    local read = h7.json.decode((tool(s, "todo_read", {}))).items
    t.eq(read[2].status, "done")
end)

t.test("done, undo, rm and clear", function()
    local s = t.session()
    tool(s, "todo_write", { items = { { text = "a", status = "pending" }, { text = "b", status = "pending" } } })
    t.eq(run(s, "todo", "done 1"), "[todo] done: a")
    t.eq(run(s, "todo", "undo 1"), "[todo] pending again: a")
    t.eq(run(s, "todo", "done 2"), "[todo] done: b")
    t.eq(run(s, "todo", "clear"), "[todo] cleared the done items")
    t.eq(run(s, "todo", "rm 1"), "[todo] removed: a")
    t.eq(run(s, "todo", ""), "[todo] the todo list is empty")
end)

t.test("Claude's TodoWrite and Codex's plan are mirrored", function()
    local s = t.session()
    t.script(s, { { type = "tool_call", id = "x1", name = "TodoWrite", kind = "other", input = { todos = {
        { content = "plan", status = "completed", activeForm = "Planning" },
        { content = "build", status = "in_progress", activeForm = "Building" },
    } } } })
    t.eq(run(s, "todo", ""), "[todo] 1. ✓ plan\n2. ▸ build")
    t.script(s, { { type = "raw", backend = "codex", data = { method = "turn/plan/updated", params = { plan = {
        { step = "build", status = "completed" },
        { step = "ship", status = "inProgress" },
    } } } } })
    t.eq(run(s, "todo", ""), "[todo] 1. ✓ build\n2. ▸ ship")
end)

t.test("bad input is refused", function()
    local s = t.session()
    local _, failed = tool(s, "todo_write", { items = { { text = "x", status = "maybe" } } })
    t.eq(failed, true)
    t.fails(function()
        t.command(s, "todo", "done 9")
    end, "command_failed")
    t.fails(function()
        t.command(s, "todo", "frob")
    end, "command_failed")
end)
