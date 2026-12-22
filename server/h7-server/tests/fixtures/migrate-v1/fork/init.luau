-- /fork [name]: branch this thread into a new chat and open it.
--
-- The new thread has this thread's transcript; its first message starts
-- a chat of its own, and this one is left as it was. It is named `name`,
-- or `fork: <this thread's name>`.
--
-- H7 installs this file as <h7-home>/scripts/fork/init.luau; edit or
-- remove it there.

h7.command("fork", "Branch this thread into a new chat: /fork [name]", function(args, ctx)
  if not ctx.session then
    ctx.notify("fork: open a thread first", "warn")
    return
  end
  local name = string.match(args or "", "^%s*(.-)%s*$")
  local result = ctx.session:fork({ name = if name ~= "" then name else nil })
  if result.error then
    ctx.notify("fork: " .. result.error, "warn")
    return
  end
  ctx.action("open_session", result.session_id)
end)
