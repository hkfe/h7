-- Test-only: reads sessions; may not drive them.
h7.command("observe", function(_, ctx)
    local lines = {}
    for _, s in h7.sessions.list() do
        table.insert(lines, s.id .. " " .. s.state)
    end
    local history = h7.sessions.history(ctx.session, 0, 3)
    table.insert(lines, "first: " .. history[1].event.type)
    local ok, e = pcall(h7.sessions.send, ctx.session, "hi")
    table.insert(lines, "send: " .. (ok and "ok" or e.code))
    ctx.notice(table.concat(lines, "\n"))
end)

h7.command("context", function(args, ctx)
    ctx.attach("from observer: " .. args)
    ctx.notice("attached")
end)

h7.command("switch", function(args, ctx)
    ctx.set_model(args)
    ctx.notice(ctx.backend.name .. " " .. table.concat(ctx.backend.models, ",") .. " " .. tostring(ctx.mode))
end)
