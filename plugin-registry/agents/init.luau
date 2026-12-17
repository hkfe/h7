-- Claude's subagents and todo lists.
--
-- ctrl+b: a full-window dashboard, like htop: a meter of every agent by
-- state, totals, a table you can sort (s) and filter (tab), and the
-- selected agent's transcript under it. enter switches to that agent's
-- transcript; esc goes back to the chat. Sessions plugins started in the
-- background (h7.agents.start, e.g. /dispatch) are rows too, `b1`, `b2`,
-- ...: enter switches to that session.
--
-- ctrl+t: the todo list in a box: the main agent's plan, then each agent
-- with its own todos under it (→ opens, ← closes).
--
-- How they move comes from the motion plugin: the spinners, the dashboard
-- and the box fading in, the refresh.

local motion = h7.require("motion")
local FILTERS = {
  { "all", nil },
  { "running", "running" },
  { "waiting", "waiting" },
  { "done", "done" },
  { "failed", "failed" },
}
local SORTS = { "#", "state", "time", "tokens" }
local SORT_COLUMN = { ["#"] = "#", state = "STATE", time = "TIME", tokens = "TOKENS" }
local RANK = { waiting = 0, failed = 1, running = 2, done = 3 }
local STATE_FG = { running = "agent", waiting = "accent", done = "ok", failed = "err" }

-- ---------------------------------------------------------------- text

local function s(text, fg, more)
  local span = { text = text, fg = fg }
  if more then
    for k, v in more do
      span[k] = v
    end
  end
  return span
end

local function width(text: string): number
  return utf8.len(text) or #text
end

local function cut(text: string, n: number): string
  if n <= 0 then
    return ""
  end
  if width(text) <= n then
    return text
  end
  local out = {}
  local i = 0
  for _, code in utf8.codes(text) do
    i += 1
    if i >= n then
      break
    end
    table.insert(out, utf8.char(code))
  end
  return table.concat(out) .. "…"
end

local function pad(text: string, n: number): string
  return text .. string.rep(" ", math.max(0, n - width(text)))
end

local function rpad(text: string, n: number): string
  return string.rep(" ", math.max(0, n - width(text))) .. text
end

local function spans_width(spans): number
  local n = 0
  for _, span in spans do
    n += width(span.text)
  end
  return n
end

-- Puts `spans` at column `at` of `line` (a list of spans `used` wide).
local function at(line, used: number, col: number, spans, fill)
  if col > used then
    table.insert(line, s(string.rep(" ", col - used), nil, fill))
    used = col
  end
  for _, span in spans do
    if fill then
      span.bg = span.bg or fill.bg
    end
    table.insert(line, span)
    used += width(span.text)
  end
  return used
end

-- A line of `left` and `right` spans, `w` wide, on background `bg`.
local function row(w: number, left, right, bg)
  local fill = if bg then { bg = bg } else nil
  local line = {}
  local used = at(line, 0, 0, left, fill)
  local rw = if right then spans_width(right) else 0
  if right then
    used = at(line, used, math.max(used + 1, w - rw), right, fill)
  end
  if bg and used < w then
    table.insert(line, s(string.rep(" ", w - used), nil, fill))
  end
  return line
end

local function now_ms(): number
  return os.time() * 1000
end

local function clock(ms: number): string
  local secs = math.max(0, math.floor(ms / 1000))
  return string.format("%d:%02d", secs // 60, secs % 60)
end

local function tokens(n: number): string
  if n >= 1000 then
    return string.format("%.1fk", n / 1000)
  end
  return tostring(n)
end

local function elapsed(agent): number
  return (agent.ended_at or now_ms()) - agent.started_at
end

local function glyph(agent)
  if agent.state == "running" then
    return motion.span("⠋", "agent", "spinner")
  elseif agent.state == "waiting" then
    return s("◆", "accent", { bold = true })
  elseif agent.state == "done" then
    return s("✓", "ok")
  end
  return s("×", "err")
end

local function activity(agent)
  if agent.state == "done" then
    return { s(agent.result or "done", "t2") }
  elseif agent.state == "failed" then
    return { s(agent.result or "failed", "err") }
  end
  local action = agent.action or "starting"
  local verb, arg = string.match(action, "^(%S+)%s*(.*)$")
  local spans = {}
  if agent.state == "waiting" then
    table.insert(spans, s("asks: ", "accent"))
  end
  table.insert(spans, s(verb or action, "t2"))
  if arg and arg ~= "" then
    table.insert(spans, s(" " .. arg, "t3"))
  end
  return spans
end

local function clip(spans, n: number)
  local out = {}
  for _, span in spans do
    local w = width(span.text)
    if n <= 0 then
      break
    end
    if w > n then
      span.text = cut(span.text, n)
      table.insert(out, span)
      break
    end
    table.insert(out, span)
    n -= w
  end
  return out
end

local function counts(agents)
  local c = { running = 0, waiting = 0, done = 0, failed = 0 }
  for _, agent in agents do
    c[agent.state] += 1
  end
  return c
end

local function size(ctx)
  local columns = if ctx.size and ctx.size.columns > 0 then ctx.size.columns else 120
  local rows = if ctx.size and ctx.size.rows > 0 then ctx.size.rows else 40
  return columns, rows
end

-- ---------------------------------------------------------------- background sessions

-- The sessions plugins started in the background, as rows like agents.
local function background_rows()
  local list = {}
  for _, info in h7.sessions() do
    if info.background then
      table.insert(list, info)
    end
  end
  table.sort(list, function(a, b)
    if a.background.started_at ~= b.background.started_at then
      return a.background.started_at < b.background.started_at
    end
    return a.session_id < b.session_id
  end)
  local rows = {}
  for i, info in list do
    local bg = info.background
    local state = if info.waiting then "waiting"
      elseif info.busy then "running"
      elseif bg.ended then "failed"
      else "done"
    local result = nil
    if state == "done" then
      result = if bg.action then "idle · last " .. bg.action else "idle"
    elseif state == "failed" then
      result = "its claude ended"
    end
    table.insert(rows, {
      id = "session:" .. info.session_id,
      session_id = info.session_id,
      n = 1000 + i,
      label = "b" .. i,
      name = bg.name,
      state = state,
      action = bg.action,
      result = result,
      tools = bg.tools or 0,
      tokens = 0,
      started_at = bg.started_at,
      background = true,
    })
  end
  return rows
end

-- The session's subagents, then the background sessions.
local function all_agents(ctx)
  local agents = if ctx.session then ctx.session:agents() else {}
  for _, row in background_rows() do
    table.insert(agents, row)
  end
  return agents
end

-- ---------------------------------------------------------------- the dashboard

local dash_key, tasks_key -- set below; the views call them for keys

local dash = { filter = 1, sort = "#", selected = nil, columns = 120, rows = 40 }

local function ordered(agents)
  local want = FILTERS[dash.filter][2]
  local list = {}
  for _, agent in agents do
    if not want or agent.state == want then
      table.insert(list, agent)
    end
  end
  table.sort(list, function(a, b)
    if dash.sort == "state" and RANK[a.state] ~= RANK[b.state] then
      return RANK[a.state] < RANK[b.state]
    elseif dash.sort == "time" and elapsed(a) ~= elapsed(b) then
      return elapsed(a) > elapsed(b)
    elseif dash.sort == "tokens" and a.tokens ~= b.tokens then
      return a.tokens > b.tokens
    end
    return a.n < b.n
  end)
  return list
end

local function filter_tabs(agents)
  local c = counts(agents)
  local spans = {}
  for i, f in FILTERS do
    local n = if f[2] then c[f[2]] else #agents
    local on = i == dash.filter
    if i > 1 then
      table.insert(spans, s("  ", "t1"))
    end
    table.insert(spans, s(f[1], if on then "accent" else "t2", { bold = on, underline = on }))
    local fg = if on then "accent" elseif f[2] == "waiting" and n > 0 then "accent" else "t3"
    table.insert(spans, s(" " .. n, fg, { bold = on }))
  end
  return spans
end

local function draw_dash(ctx)
  local session = ctx.session
  local agents = all_agents(ctx)
  local status = if session then session:status() else { busy = false, cost_usd = 0 }
  local w, h = dash.columns, dash.rows
  local c = counts(agents)
  local lines = {}

  local title = { s("h7", "accent", { bold = true }), s(".dev", "accent_dim"), s("   "), s("agents", "t0b", { bold = true }) }
  table.insert(lines, row(w, { s(" ") , table.unpack(title) }, { s("esc", "t2"), s(" back to chat  ", "t3") }))
  table.insert(lines, { s(string.rep("─", w), "hair") })

  -- the meter: every agent as a block, by state
  local meter = { s("  agents ", "t3"), s("[", "t4") }
  local by_state = {}
  for _, agent in agents do
    table.insert(by_state, agent)
  end
  table.sort(by_state, function(a, b)
    if RANK[a.state] ~= RANK[b.state] then
      local ra = if a.state == "running" then -1 else RANK[a.state]
      local rb = if b.state == "running" then -1 else RANK[b.state]
      return ra < rb
    end
    return a.n < b.n
  end)
  local cells = math.max(1, math.min(3, (w - 70) // math.max(1, #agents)))
  for _, agent in by_state do
    table.insert(meter, s(string.rep("█", cells), STATE_FG[agent.state]))
  end
  table.insert(meter, s("]", "t4"))
  for _, k in { "running", "waiting", "done", "failed" } do
    table.insert(meter, s("   " .. c[k], STATE_FG[k], { bold = true }))
    table.insert(meter, s(" " .. k, "t2"))
  end
  table.insert(lines, meter)

  local total, first = 0, nil
  for _, agent in agents do
    total += agent.tokens
    first = if first then math.min(first, agent.started_at) else agent.started_at
  end
  table.insert(lines, {
    s("  tokens ", "t3"), s(tokens(total), "t1"),
    s("    cost ", "t3"), s(string.format("$%.2f", status.cost_usd or 0), "t1"),
    s("    wall ", "t3"), s(clock(if first then now_ms() - first else 0), "t1"),
    s("    main chat ", "t3"), s(if status.busy then "working" else "idle", "t2"),
  })
  table.insert(lines, row(w, { s(" filter  ", "t3"), table.unpack(filter_tabs(agents)) }, nil))

  -- the table
  local now_w = math.max(10, w - 76)
  local cols = {
    { "#", 1, 2, true },
    { "AGENT", 5, 27, false },
    { "STATE", 34, 10, false },
    { "NOW", 46, now_w, false },
    { "TOOLS", 47 + now_w, 5, true },
    { "TOKENS", 54 + now_w, 7, true },
    { "TIME", 64 + now_w, 6, true },
  }
  local header = {}
  local used = 0
  for _, col in cols do
    local on = SORT_COLUMN[dash.sort] == col[1]
    local label = col[1] .. (if on then "↓" else "")
    local x = if col[4] then col[2] + col[3] - width(label) else col[2]
    used = at(header, used, x, { s(label, if on then "accent" else "t1", { bold = true }) }, { bg = "head_bg" })
  end
  if used < w then
    table.insert(header, s(string.rep(" ", w - used), nil, { bg = "head_bg" }))
  end
  table.insert(lines, header)

  local list = ordered(agents)
  local found = false
  for _, agent in list do
    found = found or agent.id == dash.selected
  end
  if not found then
    dash.selected = if list[1] then list[1].id else nil
  end
  -- room for the table: what is left above the preview's few lines
  local room = math.max(3, h - #lines - 10)
  local index = 1
  for i, agent in list do
    if agent.id == dash.selected then
      index = i
    end
  end
  local top = math.max(1, math.min(index - room + 1, #list - room + 1))
  top = math.min(top, index)
  for i = top, math.min(#list, top + room - 1) do
    local agent = list[i]
    local sel = agent.id == dash.selected
    local fill = if sel then { bg = "sel_bg" } else nil
    local line = {}
    local u = 0
    local live = agent.state == "running" or agent.state == "waiting"
    u = at(line, u, 1, { s(rpad(agent.label or tostring(agent.n), 2), "t3") }, fill)
    local name_fg = if sel then "t0b" elseif agent.state == "done" then "t2" else "t1"
    u = at(line, u, 5, { s(cut(agent.name, 27), name_fg, { bold = sel }) }, fill)
    u = at(line, u, 34, { glyph(agent), s(" " .. agent.state, STATE_FG[agent.state]) }, fill)
    u = at(line, u, 46, clip(activity(agent), now_w - 1), fill)
    u = at(line, u, 47 + now_w, { s(rpad(tostring(agent.tools), 5), "t2") }, fill)
    u = at(line, u, 54 + now_w, { s(rpad(tokens(agent.tokens), 7), "t2") }, fill)
    -- A background session's end is not known: its time shows while it works.
    local time = if agent.background and not live then "" else clock(elapsed(agent))
    u = at(line, u, 64 + now_w, { s(rpad(time, 6), if live then "t1" else "t3") }, fill)
    if fill and u < w then
      table.insert(line, s(string.rep(" ", w - u), nil, fill))
    end
    table.insert(lines, line)
  end
  if #list == 0 then
    local what = if dash.filter == 1
      then "no agents yet — they appear when Claude starts subagents, or a plugin starts a session"
      else "no " .. FILTERS[dash.filter][1] .. " agents"
    table.insert(lines, { s("     " .. what, "t3") })
  end
  if #list > room then
    table.insert(lines, { s("     " .. #list - room .. " more  ↑↓", "t3") })
  end

  -- the selected agent: a rule, then its transcript (the TUI shows it)
  local view = nil
  local chosen = nil
  for _, agent in agents do
    if agent.id == dash.selected then
      chosen = agent
    end
  end
  table.insert(lines, {})
  if chosen then
    local what = if chosen.background then "session " .. chosen.label else "agent " .. chosen.n
    local left = {
      s("── ", "hair"), s(what, "agent", { bold = true }), s(" · ", "t4"),
      s(cut(chosen.name, 40), "t1"), s(" · ", "t4"), glyph(chosen), s(" " .. chosen.state .. " ", "t2"),
    }
    local open = if chosen.background then " switch to it " else " open its transcript "
    local right = { s(" enter", "t2"), s(open, "t3"), s("──", "hair") }
    local fill_w = w - spans_width(left) - spans_width(right)
    table.insert(left, s(string.rep("─", math.max(1, fill_w)), "hair"))
    for _, span in right do
      table.insert(left, span)
    end
    table.insert(lines, left)
    if not chosen.background then
      view = { agent_id = chosen.id }
    end
  end

  local hint = {}
  for _, key in { { "↑↓", "move" }, { "enter", "open" }, { "tab", "filter" }, { "s", "sort" }, { "esc", "chat" } } do
    table.insert(hint, s(" " .. key[1] .. " ", "t0", { bold = true, bg = "head_bg" }))
    table.insert(hint, s(" " .. key[2] .. "  ", "t3"))
  end
  ctx.screen("agents", lines, {
    view = view,
    hint = hint,
    tick_ms = motion.ms("refresh"),
    transition = motion.transition("fade", "fast", { first_only = true }),
    on_key = dash_key,
  })
end

dash_key = function(key, ctx)
  -- the window closed it itself (ctrl+c): nothing to draw
  if key == "close" then
    return
  end
  if ctx.size then
    dash.columns, dash.rows = size(ctx)
  end
  local agents = all_agents(ctx)
  local list = ordered(agents)
  local index = 1
  for i, agent in list do
    if agent.id == dash.selected then
      index = i
    end
  end
  if key == "esc" or key == "ctrl+b" or key == "q" then
    ctx.close("agents")
    return
  elseif key == "down" and list[index + 1] then
    dash.selected = list[index + 1].id
  elseif key == "up" and list[index - 1] then
    dash.selected = list[index - 1].id
  elseif key == "tab" then
    dash.filter = dash.filter % #FILTERS + 1
    dash.selected = nil
  elseif key == "shift+tab" then
    dash.filter = (dash.filter - 2) % #FILTERS + 1
    dash.selected = nil
  elseif key == "s" then
    dash.sort = SORTS[(table.find(SORTS, dash.sort) or 1) % #SORTS + 1]
  elseif key == "enter" and dash.selected then
    ctx.close("agents")
    local chosen = list[index]
    if chosen and chosen.background then
      ctx.action("open_session", chosen.session_id)
    else
      ctx.action("open_agent", dash.selected)
    end
    return
  end
  draw_dash(ctx)
end

h7.key("ctrl+b", "agents", function(ctx)
  if not ctx.session and #background_rows() == 0 then
    ctx.notify("open a chat first", "warn")
    return
  end
  dash.columns, dash.rows = size(ctx)
  draw_dash(ctx)
end)

-- ---------------------------------------------------------------- the todo list

local tasks = { selected = 1, open = {}, top = 1 }
local POPUP_W = 76

local TODO_GLYPH = {
  completed = { "✓", "ok", "t3" },
  in_progress = { "◆", "accent", "t0" },
  pending = { "○", "t3", "t2" },
}

local function mini_bar(done: number, total: number)
  local on = if total > 0 then math.floor(6 * done / total + 0.5) else 0
  return { s(string.rep("─", on), "meter_on"), s(string.rep("─", 6 - on), "meter_off") }
end

local function todo_rows(rows, todos, indent: string)
  for k, todo in todos do
    local g = TODO_GLYPH[todo.status] or TODO_GLYPH.pending
    local text = if todo.status == "in_progress" and todo.active_form then todo.active_form else todo.content
    table.insert(rows, {
      left = {
        s(indent, "t4"), s(if k == #todos then "└ " else "├ ", "t4"),
        s(g[1], g[2]), s(" ", "t1"), s(text, g[3]),
      },
    })
  end
end

local function draw_tasks(ctx)
  local session = ctx.session
  local todos = if session then session:todos() else {}
  local agents = if session then session:agents() else {}
  -- an event has no window size: the one the popup was opened at
  if ctx.size and ctx.size.rows > 0 then
    tasks.size = ctx.size
  end
  local _, h = size({ size = tasks.size })
  local rows = {}
  local done = 0
  for _, todo in todos do
    local g = TODO_GLYPH[todo.status] or TODO_GLYPH.pending
    if todo.status == "completed" then
      done += 1
    end
    table.insert(rows, {
      left = { s("  ", "t1"), s(g[1], g[2]), s(" ", "t1"), s(todo.content, g[3]) },
      pick = true,
    })
  end
  for _, agent in agents do
    local adone = 0
    for _, todo in agent.todos do
      if todo.status == "completed" then
        adone += 1
      end
    end
    local open = tasks.open[agent.id] and #agent.todos > 0
    local mark = if #agent.todos == 0 then " " elseif open then "−" else "▸"
    local right = { s("agent " .. agent.n, "agent"), s("  ", "t1") }
    if #agent.todos > 0 then
      for _, span in mini_bar(adone, #agent.todos) do
        table.insert(right, span)
      end
      table.insert(right, s(" " .. adone .. "/" .. #agent.todos, "t3"))
    else
      table.insert(right, s(clock(elapsed(agent)), "t3"))
    end
    if agent.state == "waiting" then
      table.insert(right, 1, s("waiting on you  ", "accent"))
    end
    local fg = if agent.state == "done" then "t3" elseif agent.state == "failed" then "err" else "t1"
    table.insert(rows, {
      left = { s(mark, "t3"), s(" ", "t1"), glyph(agent), s(" ", "t1"), s(agent.name, fg) },
      right = right,
      pick = true,
      agent = agent.id,
    })
    if open then
      todo_rows(rows, agent.todos, "  ")
    end
  end
  -- only items are picked, not their agents' todos
  local picks = {}
  for i, r in rows do
    if r.pick then
      table.insert(picks, i)
    end
  end
  tasks.selected = math.clamp(tasks.selected, 1, math.max(1, #picks))
  local chosen = picks[tasks.selected]
  local inner = POPUP_W - 2
  local k = math.max(1, math.min(#rows, h - 8))
  if chosen then
    if chosen < tasks.top then
      tasks.top = chosen
    elseif chosen >= tasks.top + k then
      tasks.top = chosen - k + 1
    end
  end
  tasks.top = math.clamp(tasks.top, 1, math.max(1, #rows - k + 1))
  local lines = {}
  for i = tasks.top, math.min(#rows, tasks.top + k - 1) do
    local r = rows[i]
    local sel = i == chosen
    local left = { s(if sel then "▌" else " ", "accent") }
    for _, span in r.left do
      table.insert(left, span)
    end
    if sel then
      left[#left].fg = "t0b"
      left[#left].bold = true
    end
    local rw = if r.right then spans_width(r.right) + 1 else 0
    left = clip(left, inner - rw - 1)
    local right = if r.right then table.clone(r.right) else nil
    if right then
      table.insert(right, s(" ", "t1"))
    end
    table.insert(lines, row(inner, left, right, if sel then "sel_bg" else nil))
  end
  if #rows == 0 then
    table.insert(lines, { s("   no tasks yet", "t3") })
  end
  local right = done .. "/" .. #todos
  if #agents > 0 then
    right ..= " · " .. #agents .. (if #agents == 1 then " agent" else " agents")
  end
  ctx.popup("tasks", {
    title = "tasks",
    right = right,
    footer = "↑↓ move · →← open/close · ctrl+t close",
    lines = lines,
    width = POPUP_W,
    transition = motion.transition("fade", "fast", { first_only = true }),
  }, tasks_key)
  tasks.rows = rows
  tasks.picks = picks
end

tasks_key = function(key, ctx)
  -- "close": the window closed it itself (ctrl+c); it stays closed, and
  -- every other window drops it too (the view is gone for them as well)
  if key == "close" then
    tasks.shown = false
    tasks.chat = nil
    ctx.close("tasks")
    return
  end
  if key == "esc" or key == "ctrl+t" then
    tasks.shown = false
    tasks.chat = nil
    ctx.close("tasks")
    return
  end
  local picks = tasks.picks or {}
  local chosen = tasks.rows and tasks.rows[picks[tasks.selected] or 0]
  if key == "down" then
    tasks.selected = math.min(#picks, tasks.selected + 1)
  elseif key == "up" then
    tasks.selected = math.max(1, tasks.selected - 1)
  elseif (key == "right" or key == "enter") and chosen and chosen.agent then
    tasks.open[chosen.agent] = true
  elseif key == "left" and chosen and chosen.agent then
    tasks.open[chosen.agent] = nil
  elseif key ~= "tick" then
    return
  end
  draw_tasks(ctx)
end

h7.key("ctrl+t", "tasks", function(ctx)
  if not ctx.session then
    ctx.notify("open a chat first", "warn")
    return
  end
  tasks.shown = true
  tasks.chat = ctx.session:status().session_id
  draw_tasks(ctx)
end)

-- the open popup follows the todos and the agents as they change
local function follow_tasks(_, ctx)
  if tasks.shown and ctx.session and ctx.session:status().session_id == tasks.chat then
    draw_tasks(ctx)
  end
end
h7.on("todos", follow_tasks)
h7.on("agent", follow_tasks)
