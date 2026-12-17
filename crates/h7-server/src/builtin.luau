-- H7's own commands, embedded in h7-server. They are listed with source
-- "h7" and go before the user's scripts of the same name.

local function chat_id(ctx)
  local id = ctx.session and ctx.session:status().session_id
  if not id then
    ctx.notify("send a message first: the chat has no id yet", "warn")
  end
  return id
end

local function need_session(ctx)
  if not ctx.session then
    ctx.notify("open a chat first", "warn")
  end
  return ctx.session
end

h7.command("clear", "Start a new chat in this folder", function(_, ctx)
  ctx.action("clear_screen")
end)

h7.command("model", "Switch the model: /model <name>", function(args, ctx)
  local session = need_session(ctx)
  if not session then
    return
  end
  if args == "" then
    ctx.notify("model: " .. (session:status().model or "the default"))
  else
    session:set_model(args)
  end
end)

h7.command("mode", "Switch the permission mode: /mode <default|acceptEdits|plan>", function(args, ctx)
  local session = need_session(ctx)
  if not session then
    return
  end
  if args == "" then
    ctx.notify("permission mode: " .. session:status().mode)
  else
    session:set_mode(args)
  end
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

h7.command("help", "Keys and commands", function(_, ctx)
  ctx.action("help")
end)

h7.command("quit", "Leave H7", function(_, ctx)
  ctx.action("quit")
end)
