--! permissions: bypass
-- /model and /mode. Without an argument each opens a list in the
-- approval box's style: what each one is, the current one marked; arrows
-- or numbers choose, enter applies. After the model, /model asks how hard
-- it should think (the effort; enter keeps it; `default` leaves it to the
-- CLI). `/model haiku`, `/model opus high` and `/mode plan` set them at once.
--
-- The models and their efforts are the thread's agent's own, from
-- session:catalog(): Claude Code's aliases on a Claude thread, another
-- agent's models on its threads. An agent that lists none still takes a
-- name typed after /model.
--
-- The CLI takes the effort only when it starts, so a new one applies from
-- the next message: H7 restarts it then, resuming the chat.
--
-- bypassPermissions turns every approval off, so only a plugin with the
-- `bypass` permission may set it; this one is H7's own and may.
--
-- H7 installs this file as <h7-home>/scripts/models/init.luau; edit the
-- modes there.

local MODES = {
  { name = "default", description = "Ask before edits and commands" },
  { name = "acceptEdits", description = "Make edits without asking; ask before commands" },
  { name = "plan", description = "Read and plan only; change nothing" },
  { name = "auto", description = "Claude checks each action and runs the safe ones without asking" },
  { name = "bypassPermissions", description = "Never ask (only where the CLI allows it)" },
}

-- The first row of each list: leave it to the agent.
local DEFAULT_MODEL = { name = "default", description = "The agent's own default" }
local DEFAULT_EFFORT = { name = "default", description = "What the CLI picks for the model" }

-- What each effort means, for the list; one the agent names that is not
-- here shows with no description.
local EFFORT_ABOUT = {
  low = "Quick answers, little thinking",
  medium = "Some thinking, for everyday tasks",
  high = "Thinks it through",
  xhigh = "Thinks hard, for tricky problems",
  max = "Thinks as long as it needs",
}

-- The name in `list` that `name` is, ignoring case, else nil.
local function named(list, name: string): string?
  for _, item in list do
    if string.lower(item.name) == string.lower(name) then
      return item.name
    end
  end
  return nil
end

local function names(list): string
  local out = {}
  for _, item in list do
    table.insert(out, item.name)
  end
  return table.concat(out, ", ")
end

-- Whether the thread is still on agent `backend`, whose models or efforts
-- an open list shows: another window may have changed it since, and the new
-- agent would be started with a name it does not know. Says so if not.
local function still_on(session, backend: string?, ctx): boolean
  if session:status().backend == backend then
    return true
  end
  ctx.notify("the thread changed agent meanwhile: run /model again", "warn")
  return false
end

-- What the thread's agent offers, or nil from a server too old to say.
local function catalog_of(session)
  local ok, catalog = pcall(function()
    return session:catalog()
  end)
  return if ok then catalog else nil
end

-- The models to list: `default`, then the agent's, but the hidden ones.
local function model_list(catalog)
  local list = { DEFAULT_MODEL }
  for _, model in catalog.models do
    if not model.hidden then
      table.insert(list, { name = model.id, description = model.description })
    end
  end
  return list
end

-- The efforts `model` takes: its own if the agent lists it, else every
-- effort any of the agent's models takes (`default` and a full id are
-- none of them). `default` first.
local function effort_list(catalog, model: string?)
  local found = nil
  for _, m in catalog.models do
    if model and m.id == model then
      found = m.efforts
    end
  end
  local list = { DEFAULT_EFFORT }
  local seen = {}
  local function add(effort: string)
    if not seen[effort] then
      seen[effort] = true
      table.insert(list, { name = effort, description = EFFORT_ABOUT[effort] or "" })
    end
  end
  if found then
    for _, effort in found do
      add(effort)
    end
  else
    for _, m in catalog.models do
      for _, effort in m.efforts do
        add(effort)
      end
    end
  end
  return list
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

-- The row the session's model is: only the very name. A full id
-- (`claude-opus-5-5`, `sonnet[1m]`) is none of them, so picking the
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
  local catalog = catalog_of(session)
  if args ~= "" then
    -- Checked here: a chat without a running CLI keeps any text and
    -- passes it to the next launch, which fails then. A model name is
    -- the agent's to check; an effort is checked when the agent lists
    -- the efforts.
    local model, effort = string.match(args, "^(%S+)%s+(%S+)$")
    if model then
      local efforts = if catalog then effort_list(catalog, model) else nil
      if efforts and #efforts > 1 and not named(efforts, effort) then
        return ctx.notify("effort is one of " .. names(efforts) .. ", not " .. effort, "warn")
      end
      session:set_model(model)
      set_effort(session, effort, ctx)
    elseif string.find(args, "%s") then
      ctx.notify("usage: /model <model> [effort]", "warn")
    else
      session:set_model(args)
    end
    return
  end
  if not catalog or #catalog.models == 0 then
    local agent = if catalog then catalog.backend else "this agent"
    return ctx.notify(agent .. " lists no models: /model <name> sets one", "warn")
  end
  local status = session:status()
  local current = model_of(status.model)
  local models = model_list(catalog)
  ctx.pick("model", choices(models, current), function(index, ctx)
    local chosen = models[index]
    if not chosen or not still_on(session, status.backend, ctx) then
      return
    end
    if chosen.name ~= current then
      session:set_model(chosen.name)
    end
    -- Then how hard it thinks; enter keeps what is set, and the first
    -- row, `default`, leaves it to the CLI (with none set, it is marked).
    -- A model that takes no effort is asked none.
    local efforts = effort_list(catalog, chosen.name)
    if #efforts == 1 then
      return
    end
    local effort = session:status().effort or "default"
    ctx.pick("effort", choices(efforts, effort), function(index, ctx)
      local picked = efforts[index]
      if picked and still_on(session, status.backend, ctx) then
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
    local mode = named(MODES, (string.gsub(string.gsub(args, "^%s+", ""), "%s+$", "")))
    if not mode then
      return ctx.notify("mode is one of " .. names(MODES), "warn")
    end
    session:set_mode(mode)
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
