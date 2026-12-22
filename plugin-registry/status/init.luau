-- The status line's right side:
--   opus 5.5 high · ────── 21% · $1.84 · 2/14 tasks  ctrl+t · ◎ goal   │   ⠹ 9 running · 2 waiting  ctrl+b
-- the model and the effort H7 set, how full the context is, the chat's cost, the todo list's
-- progress, whether a /goal is on (then, briefly, `✓ goal met`), and
-- the subagents running or waiting now (then, briefly, `✓ 15 done` for
-- that batch). Parts with nothing to say are left out. The agents'
-- spinner turns and the waiting count pulses, as the motion plugin says.

local motion = h7.require("motion")

-- The key that runs `action` (`agents.threads`) now, for a hint: where
-- config.toml [keys] moved it, else `default`. Nil when it is unbound.
local function key_of(action, default)
  if not h7.keys_for then
    return default
  end
  return h7.keys_for(action)[1]
end

-- "claude-opus-5-5[1m]" -> "opus 5.5", "claude-3-5-haiku-20241022" -> "haiku 3.5".
local function short(model: string?): string
  if not model or model == "" then
    return ""
  end
  local name = string.lower(model)
  name = (string.gsub(name, "%[.*%]$", ""))
  name = (string.gsub(name, "^claude%-", ""))
  name = (string.gsub(name, "%-%d%d%d%d%d%d%d%d$", ""))
  local family, version = string.match(name, "^(%a+)%-([%d%-]+)$")
  if not family then
    version, family = string.match(name, "^([%d%-]+)%-(%a+)$")
  end
  if family and version then
    return family .. " " .. (string.gsub(version, "%-", "."))
  end
  return name
end

local function s(text, fg, more)
  local span = { text = text, fg = fg }
  if more then
    for k, v in more do
      span[k] = v
    end
  end
  return span
end

local function meter(percent: number, cells: number)
  local on = math.floor(percent / 100 * cells + 0.5)
  if percent > 0 then
    on = math.max(on, 1)
  end
  on = math.min(on, cells)
  return {
    s(string.rep("─", on), "meter_on"),
    s(string.rep("─", cells - on), "meter_off"),
  }
end

local function append(into, list)
  for _, item in list do
    table.insert(into, item)
  end
end

-- How long "✓ 15 done" stays after a batch of subagents finishes, in
-- seconds (`[plugins.status] done_seconds` in config.toml); it fades out
-- before.
local function done_seconds(): number
  local n = tonumber(h7.settings.done_seconds)
  return if n then n else 4
end

-- The subagents of the current batch, by chat: those seen running or
-- waiting since the last time none were. Everything before lives in the
-- ctrl+b dashboard only.
local batches = {}

-- `● 3 running · 1 waiting  ctrl+b` while any runs or waits; then, for a
-- few seconds, `✓ 15 done` for that batch, fading out; then nothing.
local function agents_part(agents, chat: string)
  local batch = batches[chat]
  if not batch then
    batch = { ids = {} }
    batches[chat] = batch
  end
  local running, waiting = 0, 0
  for _, agent in agents do
    if agent.state == "running" then
      running += 1
    elseif agent.state == "waiting" then
      waiting += 1
    end
  end
  if running + waiting > 0 then
    if batch.finished then
      batch.ids, batch.finished = {}, nil
    end
    for _, agent in agents do
      if agent.state == "running" or agent.state == "waiting" then
        batch.ids[agent.id] = true
      end
    end
    local spans = {
      if running > 0 then motion.span("⠋", "agent", "spinner") else s("●", "accent"),
    }
    local parts = {}
    if running > 0 then
      table.insert(parts, { s(tostring(running), "agent"), s(" running", "t2") })
    end
    if waiting > 0 then
      -- Agents waiting for you pulse, so they are seen.
      local count = s(tostring(waiting), "accent", { bold = true })
      count.anim = motion.anim("pulse")
      table.insert(parts, { count, s(" waiting", "accent") })
    end
    for i, part in parts do
      table.insert(spans, s(if i == 1 then " " else " · ", if i == 1 then "t1" else "t4"))
      append(spans, part)
    end
    local threads = key_of("agents.threads", "ctrl+b")
    if threads then
      append(spans, { s("  ", "t1"), s(threads, "t3") })
    end
    return spans
  end
  if next(batch.ids) == nil then
    return nil
  end
  local now = os.time()
  local first = batch.finished == nil
  batch.finished = batch.finished or now
  if not first and now - batch.finished >= done_seconds() then
    return nil
  end
  local done, failed = 0, 0
  for _, agent in agents do
    if batch.ids[agent.id] then
      if agent.state == "failed" then
        failed += 1
      else
        done += 1
      end
    end
  end
  -- Shown, then faded out to the background before it goes, at the same
  -- moment however often it is sent again.
  local fade = motion.anim("fade_out")
  local left = batch.finished + done_seconds() - now
  fade.delay_ms = math.max(0, left * 1000 - (fade.ms or 240))
  local spans = { s("✓", "ok", { anim = fade }), s(" " .. done .. " done", "t2", { anim = fade }) }
  if failed > 0 then
    append(spans, { s(" · ", "t4", { anim = fade }), s(failed .. " failed", "err", { anim = fade }) })
  end
  return spans, fade
end

-- Each chat's /goal, from its `goal` events: `{state, condition, at}`.
local goals = {}

-- `◎ goal` while a goal is on; then, for a few seconds, `✓ goal met`,
-- fading out; nothing once it is cleared.
local function goal_part(chat: string)
  local goal = goals[chat]
  if not goal then
    return nil
  end
  if goal.state == "set" or goal.state == "unmet" then
    return { s("◎", "accent"), s(" goal", "t2") }
  end
  -- Shown once at least, then until its time is up.
  local left = goal.at + done_seconds() - os.time()
  if goal.state ~= "met" or (goal.shown and left <= 0) then
    goals[chat] = nil
    return nil
  end
  goal.shown = true
  local fade = motion.anim("fade_out")
  fade.delay_ms = math.max(0, left * 1000 - (fade.ms or 240))
  return { s("✓", "ok", { anim = fade }), s(" goal met", "t2", { anim = fade }) }
end

local function show(ctx)
  local session = ctx.session
  if not session then
    return
  end
  local status = session:status()
  local parts = {}
  local model = short(status.model)
  if model ~= "" then
    -- the effort H7 set, beside the model: "opus 5.5 high"
    local part = { s(model, "t2") }
    if status.effort then
      table.insert(part, s(" " .. status.effort, "t3"))
    end
    table.insert(parts, part)
  end
  if (status.context_window or 0) > 0 then
    local used = math.min(status.context_tokens or 0, status.context_window)
    local percent = math.floor(used * 100 / status.context_window + 0.5)
    local part = meter(percent, 6)
    table.insert(part, s(" " .. percent .. "%", "t2"))
    table.insert(parts, part)
  elseif (status.context_tokens or 0) > 0 then
    -- a reopened chat: its files say how much, not of how much
    local n = status.context_tokens
    local amount = if n >= 1000 then string.format("%dk", math.floor(n / 1000 + 0.5)) else tostring(n)
    table.insert(parts, { s(amount .. " context", "t2") })
  end
  if (status.cost_usd or 0) > 0 then
    table.insert(parts, { s(string.format("$%.2f", status.cost_usd), "t2") })
  end
  local todos = session:todos()
  if #todos > 0 then
    local done = 0
    for _, todo in todos do
      if todo.status == "completed" then
        done += 1
      end
    end
    local part = { s(done .. "/" .. #todos, "t1"), s(" tasks", "t2") }
    local plan = key_of("agents.plan", "ctrl+t")
    if plan then
      table.insert(part, s("  ", "t1"))
      table.insert(part, s(plan, "t3"))
    end
    table.insert(parts, part)
  end
  local goal = goal_part(status.session_id or "")
  if goal then
    table.insert(parts, goal)
  end
  local spans = {}
  for i, part in parts do
    if i > 1 then
      table.insert(spans, s(" · ", "t4"))
    end
    append(spans, part)
  end
  local agent_spans, fade = agents_part(session:agents(), status.session_id or "")
  if agent_spans then
    if #spans > 0 then
      -- It fades with the batch's result, so none of it is left behind.
      table.insert(spans, s("   │   ", "t4", if fade then { anim = fade } else nil))
    end
    append(spans, agent_spans)
  end
  if #spans > 0 then
    ctx.status(spans)
  end
end

-- keys_changed: config.toml [keys] moved a key the hints show.
for _, kind in { "started", "status", "turn_ended", "todos", "agent", "keys_changed" } do
  h7.on(kind, function(_, ctx)
    show(ctx)
  end)
end

h7.on("goal", function(event, ctx)
  local session = ctx.session
  if not session then
    return
  end
  local chat = session:status().session_id or ""
  goals[chat] = { state = event.state, condition = event.condition, at = os.time() }
  show(ctx)
end)
