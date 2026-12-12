-- Test-only: counts memory changes it hears about, and may not touch project memory.
local heard = {}
h7.on("memory_changed", function(change)
    table.insert(heard, change.scope .. ":" .. change.key .. ":" .. tostring(change.by))
end)

h7.command("heard", function(_, ctx)
    ctx.notice(table.concat(heard, ","))
end)

h7.command("poke", function(_, ctx)
    h7.memory.set("global", "poked", true)
    local ok, e = pcall(h7.memory.get, "project", "x")
    ctx.notice("project: " .. e.code)
end)
