-- H7's own commands, embedded in h7-server. They are listed with source
-- "h7" and go before the user's scripts of the same name. Everything else
-- (/model, /mode, /clear, /resume, /rename, /pin, /unpin) comes from the
-- default plugins, which the user can edit or remove.

h7.command("help", "Keys and commands", function(_, ctx)
  ctx.action("help")
end)

h7.command("quit", "Leave H7", function(_, ctx)
  ctx.action("quit")
end)
