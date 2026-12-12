-- Approves reads and searches without asking, for every agent: it goes by the tool's kind, not its name.
h7.on("approval_requested", function(event, ctx)
    if event.kind == "read" or event.kind == "search" then
        ctx.approve(event.id, true)
    end
end)
