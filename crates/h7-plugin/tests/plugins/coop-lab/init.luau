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
