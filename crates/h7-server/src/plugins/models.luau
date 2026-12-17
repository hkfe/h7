-- /model and /mode. Without an argument each opens a list in the
-- approval box's style: what each one is, the current one marked; arrows
-- or numbers choose, enter applies. `/model haiku` and `/mode plan` set
-- it at once.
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

local function need_session(ctx)
  if not ctx.session then
    ctx.notify("open a chat first", "warn")
  end
  return ctx.session
end

-- Which of MODELS a full model id is: `claude-opus-5-5` is opus.
local function model_of(id: string?): string
  if not id or id == "" then
    return "default"
  end
  local lower = string.lower(id)
  for _, m in MODELS do
    if m.name ~= "default" and string.find(lower, m.name, 1, true) then
      return m.name
    end
  end
  return lower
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
    session:set_model(args)
    return
  end
  local current = model_of(session:status().model)
  ctx.pick("model", choices(MODELS, current), function(index, ctx)
    local chosen = MODELS[index]
    if chosen and chosen.name ~= current then
      session:set_model(chosen.name)
    end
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
