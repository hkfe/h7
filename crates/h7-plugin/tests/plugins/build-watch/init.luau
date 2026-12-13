local heard = {}
h7.on("build-watch:done", function(data, meta)
    table.insert(heard, meta.plugin .. ":" .. meta.name .. "=" .. tostring(data.ok))
end)
h7.ui.formatter("done", function(data)
    return { { text = "build done: " .. tostring(data.ok) } }
end)
h7.tool({ name = "build", description = "emits", input_schema = { type = "object" } }, function(input)
    h7.emit("build-watch:done", { ok = true }, input.session and { session = input.session } or nil)
    return "emitted"
end)
h7.tool({ name = "heard-self", description = "what build-watch heard", input_schema = { type = "object" } }, function()
    return table.concat(heard, ",")
end)
-- The same from a session: `/build record` records the event in that session.
h7.command("build", function(args, ctx)
    h7.emit("build-watch:done", { ok = true }, args == "record" and { session = ctx.session } or nil)
end)
