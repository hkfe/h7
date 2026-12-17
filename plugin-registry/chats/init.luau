-- The chat commands: /clear, /resume, /rename, /pin and /unpin.
--
-- H7 installs this file as <h7-home>/scripts/chats/init.luau; edit or
-- remove it there.

local function chat_id(ctx)
  local id = ctx.session and ctx.session:status().session_id
  if not id then
    ctx.notify("send a message first: the chat has no id yet", "warn")
  end
  return id
end

h7.command("clear", "Start a new chat in this folder", function(_, ctx)
  ctx.action("clear_screen")
end)

h7.command("resume", "Open another chat", function(_, ctx)
  ctx.action("resume")
end)

h7.command("rename", "Name this chat in H7: /rename <name>", function(args, ctx)
  local id = chat_id(ctx)
  if id then
    local name = h7.rename_chat(id, args)
    ctx.notify(if name then "renamed to " .. name else "name removed")
  end
end)

h7.command("pin", "Pin this chat to the top of the chat list", function(_, ctx)
  local id = chat_id(ctx)
  if id then
    h7.pin_chat(id, true)
    ctx.notify("pinned")
  end
end)

h7.command("unpin", "Unpin this chat", function(_, ctx)
  local id = chat_id(ctx)
  if id then
    h7.pin_chat(id, false)
    ctx.notify("unpinned")
  end
end)
