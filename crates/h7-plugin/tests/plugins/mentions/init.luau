-- Test-only: an @ provider with expand, a broken provider, rich completion items.
local notes = { "alpha", "beta", "gamma" }

h7.mention("notes", {
    description = "Notes kept by the test",
    complete = function(query, ctx)
        local items = {}
        for _, n in notes do
            if string.sub(n, 1, #query) == query then
                table.insert(items, { value = n, label = n .. " note", detail = "for " .. ctx.session })
            end
        end
        return items
    end,
    expand = function(value, ctx)
        return "note " .. value .. " says hi"
    end,
})

h7.mention("broken", {
    complete = function()
        error("no list today")
    end,
})

h7.command("note", {
    description = "Show a note",
    args = {
        {
            name = "title",
            type = "string",
            complete = function(prefix)
                return { { value = "alpha", label = "Alpha", detail = "the first" }, "beta" }
            end,
        },
    },
}, function(args, ctx)
    ctx.notice("note " .. args.title)
end)
