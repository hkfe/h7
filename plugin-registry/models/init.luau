--! permissions: bypass
-- /model and /mode. Without an argument each opens a list in the
-- approval box's style: what each one is, the current one marked; arrows
-- or numbers choose, enter applies. After the model, /model asks how hard
-- it should think (the effort; enter keeps it; `default` leaves it to the
-- CLI). `/model haiku`, `/model opus high` and `/mode plan` set them at once.
--
-- The CLI takes the effort only when it starts, so a new one applies from
-- the next message: H7 restarts it then, resuming the chat.
--
-- bypassPermissions turns every approval off, so only a plugin with the
-- `bypass` permission may set it; this one is H7's own and may.
--
-- H7 installs this file as <h7-home>/scripts/models/init.luau; edit the
-- lists there.

local MODELS = {
  { name = "default", description = "Your account's default model" },
  { name = "opus", description = "The most capable, for complex work" },
  { name = "sonnet", description = "Fast and capable, for everyday tasks" },
  { name = "haiku", description = "The fastest, for quick answers" },
}

local MODES = {
  { name = "default", description = "Ask before edits and commands" },
  { name = "acceptEdits", description = "Make edits without asking; ask before commands" },
  { name = "plan", description = "Read and plan only; change nothing" },
  { name = "bypassPermissions", description = "Never ask (only where the CLI allows it)" },
}

local EFFORTS = {
  { name = "default", description = "What the CLI picks for the model" },
  { name = "low", description = "Quick answers, little thinking" },
  { name = "medium", description = "Some thinking, for everyday tasks" },
  { name = "high", description = "Thinks it through" },
  { name = "xhigh", description = "Thinks hard, for tricky problems" },
  { name = "max", description = "Thinks as long as it needs" },
}

local function is_effort(name: string): boolean
  for _, e in EFFORTS do
    if e.name == name then
      return true
    end
  end
  return false
end

local function set_effort(session, effort: string, ctx)
  if effort == (session:status().effort or "default") then
    return
  end
  session:set_effort(effort)
  ctx.notify("effort " .. effort .. ": from your next message")
end

local function need_session(ctx)
  if not ctx.session then
    ctx.notify("open a chat first", "warn")
  end
  return ctx.session
end

-- The row of MODELS the session's model is: only the very name. A full
-- id (`claude-opus-5-5`, `sonnet[1m]`) is none of them, so picking the
-- alias still switches to it.
local function model_of(id: string?): string
  if not id or id == "" then
    return "default"
  end
  return id
end

local function choices(list, current: string)
  local options = {}
  for _, item in list do
    table.insert(options, { label = item.name, description = item.description, current = item.name == current })
  end
  return options
end

h7.command("model", "Switch the model", function(args, ctx)
  local session = need_session(ctx)
  if not session then
    return
  end
  if args ~= "" then
    local model, effort = string.match(args, "^(%S+)%s+(%S+)$")
    if model and is_effort(effort) then
      session:set_model(model)
      set_effort(session, effort, ctx)
    else
      session:set_model(args)
    end
    return
  end
  local current = model_of(session:status().model)
  ctx.pick("model", choices(MODELS, current), function(index, ctx)
    local chosen = MODELS[index]
    if not chosen then
      return
    end
    if chosen.name ~= current then
      session:set_model(chosen.name)
    end
    -- Then how hard it thinks; enter keeps what is set, and the first
    -- row, `default`, leaves it to the CLI (with none set, it is marked).
    local effort = session:status().effort or "default"
    ctx.pick("effort", choices(EFFORTS, effort), function(index, ctx)
      local picked = EFFORTS[index]
      if picked then
        set_effort(session, picked.name, ctx)
      end
    end)
  end)
end)

h7.command("mode", "Switch the permission mode", function(args, ctx)
  local session = need_session(ctx)
  if not session then
    return
  end
  if args ~= "" then
    session:set_mode(args)
    return
  end
  local current = session:status().mode
  ctx.pick("permission mode", choices(MODES, current), function(index, ctx)
    local chosen = MODES[index]
    if chosen and chosen.name ~= current then
      session:set_mode(chosen.name)
    end
  end)
end)
