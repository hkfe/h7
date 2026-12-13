local heard = {}
-- The broken listener comes first: the one after it still hears the event.
h7.on("build-watch:done", function(data)
    error("a broken listener")
end)
h7.on("build-watch:done", function(data, meta)
    table.insert(heard, meta.name .. "=" .. tostring(data.ok))
end)
h7.tool({ name = "heard-fan", description = "what build-fan heard", input_schema = { type = "object" } }, function()
    return table.concat(heard, ",")
end)
