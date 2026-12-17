-- The status line's right side:
--   opus 5.5 · ────── 21% · $1.84 · 2/14 tasks  ctrl+t   │   ⠹ 15 agents · 9 running · 2 waiting · 4 done  ctrl+b
-- the model, how full the context is, the chat's cost, the todo list's
-- progress, and the subagents by state. Parts with nothing to say are left
-- out. The agents' spinner turns and the waiting count pulses, as the
-- motion plugin says.

local motion = h7.require("motion")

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

local function agents_part(agents)
  local count = { running = 0, waiting = 0, done = 0, failed = 0 }
  for _, agent in agents do
    count[agent.state] = (count[agent.state] or 0) + 1
  end
  local busy = count.running > 0
  local spans = {
    if busy then motion.span("⠋", "agent", "spinner") else s("●", "agent"),
    s(" " .. #agents .. (if #agents == 1 then " agent" else " agents"), "t1"),
  }
  local looks = {
    { "running", "agent", "t2", false },
    { "waiting", "accent", "accent", true },
    { "done", "ok", "t2", false },
    { "failed", "err", "t2", false },
  }
  for _, look in looks do
    local n = count[look[1]]
    if n > 0 then
      -- Agents waiting for you pulse, so they are seen.
      local count = s(tostring(n), look[2], { bold = look[4] })
      if look[1] == "waiting" then
        count.anim = motion.anim("pulse")
      end
      append(spans, {
        s(" · ", "t4"),
        count,
        s(" " .. look[1], look[3]),
      })
    end
  end
  append(spans, { s("  ", "t1"), s("ctrl+b", "t3") })
  return spans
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
    table.insert(parts, { s(model, "t2") })
  end
  if (status.context_window or 0) > 0 then
    local used = math.min(status.context_tokens or 0, status.context_window)
    local percent = math.floor(used * 100 / status.context_window + 0.5)
    local part = meter(percent, 6)
    table.insert(part, s(" " .. percent .. "%", "t2"))
    table.insert(parts, part)
  elseif (status.context_tokens or 0) > 0 then
    -- a reopened chat: its files say how much, not of how much
    table.insert(parts, { s(string.format("%dk context", math.floor(status.context_tokens / 1000 + 0.5)), "t2") })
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
    table.insert(parts, {
      s(done .. "/" .. #todos, "t1"),
      s(" tasks", "t2"),
      s("  ", "t1"),
      s("ctrl+t", "t3"),
    })
  end
  local spans = {}
  for i, part in parts do
    if i > 1 then
      table.insert(spans, s(" · ", "t4"))
    end
    append(spans, part)
  end
  local agents = session:agents()
  if #agents > 0 then
    if #spans > 0 then
      table.insert(spans, s("   │   ", "t4"))
    end
    append(spans, agents_part(agents))
  end
  if #spans > 0 then
    ctx.status(spans)
  end
end

for _, kind in { "started", "status", "turn_ended", "todos", "agent" } do
  h7.on(kind, function(_, ctx)
    show(ctx)
  end)
end
