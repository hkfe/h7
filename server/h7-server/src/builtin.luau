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

-- What to quote in a bug report: H7's version and the branch it was built
-- from, the system, the window and the open chat's model, mode and state.
h7.command("version", "H7's version and debug details", function(_, ctx)
  local about = h7.about()
  local lines = {
    "H7 " .. about.version .. (if about.ref ~= "" then " (built from " .. about.ref .. ")" else ""),
    "System: " .. about.os .. " " .. about.arch,
  }
  local client = ctx.client
  if client then
    local window = "this window: " .. client.kind .. " " .. client.name .. " " .. client.version
    local p = client.platform
    local system = p.os
    if p.arch ~= "" then
      system = if system == "" then p.arch else system .. "/" .. p.arch
    end
    if system ~= "" then window ..= " on " .. system end
    if p.terminal and p.terminal ~= "" then window ..= " (" .. p.terminal .. ")" end
    table.insert(lines, window .. ", protocol " .. client.protocol)
  end
  local session = ctx.session
  if session then
    local s = session:status()
    local context = ""
    if (s.context_window or 0) > 0 then
      context = string.format(", context %d%%", math.floor(100 * (s.context_tokens or 0) / s.context_window))
    end
    table.insert(lines, "Model: " .. tostring(s.model or "default") .. ", mode " .. tostring(s.mode)
      .. (if s.effort then ", effort " .. s.effort else ""))
    table.insert(lines, string.format("Chat: %s%s, cost $%.2f, %d subagents",
      if s.busy then "working" else "idle", context, s.cost_usd or 0, #session:agents()))
  else
    table.insert(lines, "Chat: none open")
  end
  ctx.notify(table.concat(lines, "\n"))
end)
