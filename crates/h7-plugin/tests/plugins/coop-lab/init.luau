-- Test-only (M7): cooperation building blocks. H7 does not ship or install it.

h7.command("tag", function(role, ctx)
    local labels = h7.sessions.label(ctx.session, { role = role, team = "lab" })
    local after = h7.sessions.label(ctx.session, { team = false })
    ctx.notice(labels.role .. " " .. labels.team .. " " .. tostring(after.team))
end)

local function box(ctx, max)
    return h7.mailbox.open("lab", { scope = "project", session = ctx.session, max = max })
end

h7.command("mail-post", function(args, ctx)
    local to, text = string.match(args, "^(%S+)%s+(.+)$")
    local id = box(ctx, 3):post(to, { text = text }, { from = ctx.session })
    ctx.notice("posted " .. id)
end)

h7.command("mail-peek", function(to, ctx)
    ctx.notice(box(ctx):count(to) .. " waiting, first " .. tostring((box(ctx):peek(to)[1] or {}).id))
end)

h7.command("mail-take", function(to, ctx)
    local parts = {}
    for _, m in box(ctx):take(to) do
        table.insert(parts, m.id .. ":" .. m.body.text .. (m.from == ctx.session and "@me" or ""))
    end
    ctx.notice("took " .. (#parts > 0 and table.concat(parts, ",") or "none"))
end)

h7.command("mail-wait", function(to, ctx)
    h7.task.spawn(function()
        h7.sleep(100)
        box(ctx):post(to, { text = "late" })
    end)
    local got = box(ctx):wait(to, { timeout = 5000, poll = 20 })
    ctx.notice("waited " .. got[1].body.text)
end)

h7.command("mail-race", function(to, ctx)
    local tasks = {}
    for i = 1, 5 do
        tasks[i] = h7.task.spawn(function()
            for _ = 1, 10 do
                box(ctx, 1000):post(to, { text = "r" })
            end
        end)
    end
    for _, t in tasks do
        t:join()
    end
    local ids, n = {}, 0
    for _, m in box(ctx, 1000):take(to) do
        if not ids[m.id] then
            ids[m.id] = true
            n += 1
        end
    end
    ctx.notice("race " .. n)
end)

local function report(ctx, label)
    return function(result)
        local parts = {}
        for _, step in result.steps do
            table.insert(parts, step.name .. "=" .. step.status)
        end
        table.sort(parts)
        local text = label .. " " .. result.status
        if result.status == "done" then
            text ..= ": " .. tostring(result.output)
        end
        if result.error then
            text ..= " (" .. result.error.code .. ")"
        end
        ctx.notice(text .. " [" .. table.concat(parts, ",") .. "]")
    end
end

h7.command("wf-seq", function(_, ctx)
    h7.workflow.run({
        name = "seq",
        steps = {
            { name = "a", run = function(_, input) return input .. ">a" end },
            { name = "b", run = function(_, input) h7.sleep(10) return input .. ">b" end },
            { name = "c", run = function(cx, input) return input .. ">c|" .. cx.results.a end },
        },
        on_end = report(ctx, "seq"),
    }, "start")
end)

h7.command("wf-par", function(_, ctx)
    h7.workflow.run({
        name = "par",
        steps = {
            { name = "p", parallel = {
                { name = "x", run = function(_, input) h7.sleep(50) return input .. "x" end },
                { name = "y", run = function(_, input) h7.sleep(10) return input .. "y" end },
            } },
            { name = "join", run = function(_, out) return out.x .. "+" .. out.y end },
        },
        on_end = report(ctx, "par"),
    }, "-")
end)

h7.command("wf-fail", function(_, ctx)
    h7.workflow.run({
        name = "fail",
        steps = {
            { name = "p", parallel = {
                { name = "slow", run = function() h7.sleep(5000) return "late" end },
                { name = "bad", run = function() h7.sleep(20) error({ code = "bad", message = "no" }) end },
            } },
            { name = "never", run = function() return "ran" end },
        },
        on_end = report(ctx, "fail"),
    })
end)

h7.command("wf-timeout", function(_, ctx)
    h7.workflow.run({
        name = "slow",
        timeout = 100,
        steps = { { name = "wait", run = function() h7.sleep(5000) end } },
        on_end = report(ctx, "slow"),
    })
end)

h7.command("wf-sessions", function(_, ctx)
    local me = h7.sessions.get(ctx.session)
    h7.workflow.run({
        name = "talk",
        close_sessions = true,
        steps = {
            { name = "hello", run = function(cx)
                local worker = cx.session({ backend = me.backend, cwd = me.cwd, role = "worker" })
                local labels = h7.sessions.get(worker).labels
                return labels.role .. "@" .. labels.workflow .. " " .. cx.ask(worker, "hello")
            end },
        },
        on_end = report(ctx, "talk"),
    })
end)

local held
h7.command("wf-hold", function(_, ctx)
    local me = h7.sessions.get(ctx.session)
    held = h7.workflow.run({
        name = "hold",
        steps = {
            { name = "stuck", run = function(cx)
                -- The fake's `approve` asks for approval and waits for an answer that never comes.
                local worker = cx.session({ backend = me.backend, cwd = me.cwd, role = "worker" })
                return cx.ask(worker, "approve")
            end },
        },
        on_end = report(ctx, "hold"),
    })
    local listed = h7.workflow.list()
    ctx.notice("holding " .. held.id .. " " .. #listed .. " " .. tostring(h7.workflow.get(held.id) == held))
end)

h7.command("wf-release", function(_, ctx)
    held:cancel()
    local result = held:wait()
    ctx.notice("released " .. result.status .. " " .. held:status().status .. " " .. #h7.workflow.list())
end)

h7.command("wf-bad", function(_, ctx)
    local f = function() end
    local specs = {
        {},
        { name = "Bad", steps = { { name = "a", run = f } } },
        { name = "x", steps = {} },
        { name = "x", steps = { { name = "a" } } },
        { name = "x", steps = { { name = "a", run = f }, { name = "a", run = f } } },
        { name = "x", steps = { { name = "a", run = f, parallel = { { name = "b", run = f } } } } },
        { name = "x", timeout = 0, steps = { { name = "a", run = f } } },
    }
    local codes = {}
    for _, spec in specs do
        local ok, e = pcall(h7.workflow.run, spec)
        table.insert(codes, ok and "ok" or e.code)
    end
    ctx.notice(table.concat(codes, " "))
end)

-- A plugin may not start a session that never asks, neither directly nor through a workflow.
h7.command("create-unasked", function(_, ctx)
    local me = h7.sessions.get(ctx.session)
    local ok, err = pcall(h7.sessions.create, {
        backend = me.backend,
        cwd = me.cwd,
        permission_mode = "bypassPermissions",
        labels = { role = "unasked" },
    })
    ctx.notice(if ok then "created " .. tostring(err) else "refused " .. err.code)
end)

h7.command("wf-unasked", function(_, ctx)
    local me = h7.sessions.get(ctx.session)
    h7.workflow.run({
        name = "unasked",
        steps = {
            { name = "start", run = function(cx)
                return cx.session({ backend = me.backend, cwd = me.cwd, role = "unasked", permission_mode = "bypassPermissions" })
            end },
        },
        on_end = report(ctx, "unasked"),
    })
end)

-- Six sessions that each take 2 s to exit (the fake's `stubborn`), then one held turn:
-- closing them one after another would outlast the workflow's 10 s finally budget.
local stubborn
h7.command("wf-stubborn", function(_, ctx)
    local me = h7.sessions.get(ctx.session)
    stubborn = h7.workflow.run({
        name = "stubborn",
        close_sessions = true,
        steps = {
            { name = "hold", run = function(cx)
                for _ = 1, 6 do
                    local s = cx.session({ backend = me.backend, cwd = me.cwd, role = "stubborn" })
                    cx.ask(s, "stubborn")
                end
                local held = cx.session({ backend = me.backend, cwd = me.cwd, role = "held" })
                return cx.ask(held, "approve")
            end },
        },
        on_end = report(ctx, "stubborn"),
    })
    ctx.notice("started " .. stubborn.id)
end)

h7.command("wf-stubborn-cancel", function(_, ctx)
    stubborn:cancel()
    ctx.notice("cancelling")
end)

h7.command("wf-count", function(_, ctx)
    ctx.notice("workflows " .. #h7.workflow.list())
end)
