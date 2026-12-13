-- Test fixture only: H7 ships no plugins.
local seen = {}
-- Made while init.luau runs: batches are delivered once the load has finished.
h7.fs.watch(h7.plugin.dir, { recursive = false, debounce_ms = 50 }, function(events)
    for _, e in events do
        table.insert(seen, e.kind .. " " .. string.match(e.path, "[^/\\]+$"))
    end
end)

h7.command("inbox", function(_, ctx)
    ctx.notice("seen: " .. table.concat(seen, ", "))
end)
