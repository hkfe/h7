-- Test-only: notes every session it hears was created.
local heard = {}
h7.on("session_created", function(info)
    table.insert(heard, info.session .. ":" .. info.backend .. ":" .. info.creator.by)
end)

h7.command("created", function(_, ctx)
    ctx.notice(table.concat(heard, ","))
end)
