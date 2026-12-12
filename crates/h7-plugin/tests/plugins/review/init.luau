-- Test-only: declared arguments, completion and a key binding.
h7.command("review", {
    description = "Review a file with a focus",
    args = {
        { name = "file", type = "path", description = "the file to review" },
        { name = "focus", type = "enum", values = { "bugs", "style", "tests" }, optional = true },
        { name = "note", type = "rest", optional = true, complete = function(prefix)
            return { "carefully", "quickly", "please" }
        end },
    },
}, function(args, ctx)
    ctx.notice(args.file .. "|" .. tostring(args.focus) .. "|" .. tostring(args.note))
end)

h7.command("plain", function(args, ctx) ctx.notice("plain:" .. args) end)

h7.key("ctrl+r", "review", "README.md bugs")
h7.key("alt+m", "model")
