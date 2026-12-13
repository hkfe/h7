-- Test-only fixture: /notify <text>, /copy <text> and /paste report what h7.os answered.
local function report(ctx, what, r)
    ctx.notice(what .. ": " .. (if r.ok then "ok" else r.reason))
end

h7.command("notify", function(args, ctx)
    report(ctx, "notify", h7.os.notify({ title = "notifier", body = args }))
end)

h7.command("copy", function(args, ctx)
    report(ctx, "copy", h7.os.clipboard.set(args))
end)

h7.command("paste", function(_, ctx)
    local ok, e = pcall(h7.os.clipboard.get)
    ctx.notice("paste: " .. (if ok then "allowed" else e.code))
end)
