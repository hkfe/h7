-- Test fixture only: H7 ships no plugins.
h7.command("gitver", function(_, ctx)
    local lines = {}
    local p = h7.process.spawn({
        cmd = "git",
        args = { "--version" },
        stdout = function(line) table.insert(lines, line) end,
    })
    local r = p:wait()
    ctx.notice(string.format("%s (exit %d)", lines[1] or "?", r.code))
end)

h7.command("gitfault", function(_, ctx)
    local p = h7.process.spawn({
        cmd = "git",
        args = { "--version" },
        stdout = function() error("callback failed on purpose") end,
    })
    p:wait()
    ctx.notice("waited")
end)
