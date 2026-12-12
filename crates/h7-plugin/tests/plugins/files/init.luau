-- Test-only: files inside and outside the grants, a program outside the grants, timers.
h7.command("files", function(_, ctx)
    local out = {}
    local root = ctx.cwd
    table.insert(out, "exists " .. tostring(h7.fs.exists(root .. "/a.txt")))
    table.insert(out, "read " .. h7.fs.read(root .. "/a.txt"))
    local names = {}
    for _, e in h7.fs.list(root) do table.insert(names, e.name .. ":" .. e.kind) end
    table.insert(out, "list " .. table.concat(names, ","))
    local ok, e = pcall(h7.fs.write, root .. "/b.txt", "no")
    table.insert(out, "write project " .. (ok and "ok" or e.code))
    ok, e = pcall(h7.exec, "curl", {})
    table.insert(out, "curl " .. (ok and "ok" or e.code))
    ctx.notice(table.concat(out, "\n"))
end)

local ticks = 0
local timer = h7.every(100, function() ticks += 1 end)
h7.after(50, function() ticks += 100 end)
h7.command("ticks", function(_, ctx) ctx.notice(tostring(ticks)) end)
h7.command("stop-ticks", function(_, ctx) timer:cancel() timer:cancel() ctx.notice("stopped") end)
