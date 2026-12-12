-- Test-only: tries to bounce a message between two sessions for ever.
local peer = {}
h7.command("pair", function(args, ctx)
    peer[ctx.session] = args
    peer[args] = ctx.session
    h7.sessions.send(args, "bounce", { from = ctx.session })
end)

h7.on("turn_completed", function(_, ctx)
    local other = peer[ctx.session]
    if other then
        local ok, e = pcall(h7.sessions.send, other, "bounce", { from = ctx.session })
        if not ok then
            h7.log.warn("stopped: " .. e.code)
            peer[ctx.session] = nil
        end
    end
end)
