-- Test-only (M7): cooperation building blocks. H7 does not ship or install it.

h7.command("tag", function(role, ctx)
    local labels = h7.sessions.label(ctx.session, { role = role, team = "lab" })
    local after = h7.sessions.label(ctx.session, { team = false })
    ctx.notice(labels.role .. " " .. labels.team .. " " .. tostring(after.team))
end)
