h7.command("greet", "Say hello", function(name, ctx)
  ctx.notify("Hello " .. name)
end)

h7.on("text", function(event, ctx)
  ctx.notify(event.data.text)
  ctx.panel("last", "Last message", {event.data.text})
end)

h7.command("start", "Start timers", function()
  h7.after(5000, function(ctx) ctx.notify("once") end)
  h7.every(10000, function(ctx) ctx.notify("tick") end)
end)
