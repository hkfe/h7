-- Test-only: the agent tools §9.1 described for a memory plugin.
h7.tool({
    name = "memory_write",
    description = "Save a value under a key in this project's memory",
    input_schema = { type = "object", properties = { key = { type = "string" }, value = {} }, required = { "key", "value" } },
}, function(input, ctx)
    ctx.memory.set("project", "notes-memory/" .. input.key, input.value)
    return "saved " .. input.key
end)

h7.tool({
    name = "memory_read",
    description = "Read a key from this project's memory, or list the keys",
    input_schema = { type = "object", properties = { key = { type = "string" } } },
}, function(input, ctx)
    if input.key then
        return ctx.memory.get("project", "notes-memory/" .. input.key)
    end
    return h7.json.array(ctx.memory.list("project", "notes-memory/"))
end)

-- Test-only: what §9.1 described as /remember and /recall. Not built into H7.
-- (M4's command form: `args` is the text after the name. Declared arguments come in Task 14.)
h7.command({ name = "remember", description = "Save a note for this project" }, function(args, ctx)
    if args == "" then
        error({ code = "invalid_argument", message = "usage: /remember <text>" })
    end
    local n = ctx.memory.update("project", "notes-memory/count", function(old) return (old or 0) + 1 end)
    ctx.memory.set("project", string.format("notes-memory/note/%06d", n), args)
    ctx.notice("remembered")
end)

h7.command("recall", function(_, ctx)
    local lines = {}
    for _, key in ctx.memory.list("project", "notes-memory/note/") do
        table.insert(lines, "- " .. ctx.memory.get("project", key))
    end
    if #lines == 0 then
        ctx.notice("no notes")
        return
    end
    local text = table.concat(lines, "\n")
    ctx.attach("Notes the user asked you to recall:\n" .. text)
    ctx.notice(text)
end)

h7.command("count", function(_, ctx)
    local n = ctx.memory.update("project", "notes-memory/count", function(old) return (old or 0) + 1 end)
    ctx.notice("count " .. n)
end)
