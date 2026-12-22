-- /hello <name>: a notice that says hello. plugins.yml checks this plugin
-- when the publish gates change but no plugin does.

h7.command("hello", "Say hello: /hello <name>", function(args, ctx)
  local name = if args == "" then "there" else args
  ctx.notify("Hello " .. name)
end)
