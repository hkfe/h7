-- Test-only fixture: /fetch <url> does h7.http.request and reports the outcome as a notice.
h7.command("fetch", function(args, ctx)
    local ok, r = pcall(h7.http.request, { url = args })
    if ok then
        ctx.notice(r.status .. " " .. r.body)
    else
        ctx.notice(r.code .. ": " .. r.message)
    end
end)
