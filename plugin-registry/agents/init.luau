-- Every thread on the server, and Claude's todo lists.
--
-- ctrl+b: the threads list. Every live thread, in any folder and any
-- window: this window's first (▶), then the ones that need you (waiting
-- on an answer with no window on them, the oldest wait first), then the
-- rest by last activity, then the dormant ones, dimmed. Each thread's
-- running subagents are under it; its finished ones fold into one
-- `✓ N done` row that enter unfolds. Enter goes to a thread, or into a
-- subagent's transcript (esc there comes back here). It opens on the
-- first thread that needs you, so ctrl+b, enter is the jump.
--
-- ctrl+t: the todo list in a box: the main agent's plan, then each agent
-- with its own todos under it (→ opens, ← closes).
--
-- The list is a `list` piece: the window lays it out, cuts the text to
-- its width and counts the times up itself.

local motion = h7.require("motion")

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

local function size(ctx)
  local columns = if ctx.size and ctx.size.columns > 0 then ctx.size.columns else 120
  local rows = if ctx.size and ctx.size.rows > 0 then ctx.size.rows else 40
  return columns, rows
end

-- ---------------------------------------------------------------- the threads list

local tasks_key -- set below; the popup calls it for keys

-- Redraws of open lists wait this long, so a burst of events draws once.
local REDRAW_MS = 250
local HINTS = { { "↑↓", "move" }, { "enter", "open" }, { "esc", "back" } }
local COLUMNS = {
  { key = "name", min = 12, max = 30, flex = true },
  { key = "where", min = 14, max = 14, drop = 1 },
  { key = "now", min = 12, flex = true },
  { key = "time", kind = "ago", align = "right", min = 3 },
}

-- The windows whose list is open, by window id: what each has unfolded.
local lists = {}
local pending = nil

local function folder(cwd: string): string
  return string.match(cwd, "([^/\\]+)[/\\]*$") or cwd
end

-- `Bash cargo test` as its verb, then the rest dimmer.
local function doing(action: string?, fg: string?)
  if not action or action == "" then
    return {}
  end
  local verb, rest = string.match(action, "^(%S+)%s*(.*)$")
  local spans = { s(verb or action, fg or "t2") }
  if rest and rest ~= "" then
    table.insert(spans, s(" " .. rest, "t3"))
  end
  return spans
end

local function asks(text: string?)
  if not text or text == "" then
    return { s("waiting on you", "accent") }
  end
  local spans = { s("asks: ", "accent") }
  for _, span in doing(text, "t1") do
    table.insert(spans, span)
  end
  return spans
end

local function thread_glyph(info)
  if info.dormant then
    return s("○", "t4")
  elseif info.waiting then
    return s("◆", "accent", { bold = true })
  elseif info.busy then
    return motion.span("⠋", "agent", "spinner")
  elseif info.background and info.background.ended then
    return s("×", "err")
  end
  return s("·", "t3")
end

local function thread_now(info)
  if info.dormant then
    return {}
  elseif info.waiting then
    return asks(info.asks)
  elseif info.busy then
    if info.action then
      return doing(info.action)
    end
    return { s("thinking", "t3") }
  elseif info.background and info.background.ended then
    return { s("its claude ended", "err") }
  end
  return { s("idle", "t3") }
end

local function where(info, here: boolean)
  local n = info.attached_clients or 0
  if here then
    return { s(if n > 1 then "here +" .. (n - 1) else "here", "accent") }
  elseif n > 0 then
    return { s(n .. (if n == 1 then " window" else " windows"), "t2") }
  end
  return { s(folder(info.cwd or ""), "t3") }
end

local function needs_you(info, here: boolean): boolean
  return info.waiting and not info.dormant and not here and (info.attached_clients or 0) == 0
end

-- Every thread, in the list's order: here, need you, the rest by last
-- activity, dormant. `here_key` is the window's thread's key.
local function ordered_threads(here_key)
  local here, need, active, dormant = {}, {}, {}, {}
  for _, info in h7.sessions() do
    local is_here = here_key ~= nil and info.key == here_key
    if is_here then
      table.insert(here, info)
    elseif needs_you(info, false) then
      table.insert(need, info)
    elseif info.dormant then
      table.insert(dormant, info)
    else
      table.insert(active, info)
    end
  end
  local function by(oldest: boolean)
    return function(a, b)
      local x, y = a.since_ms or 0, b.since_ms or 0
      if x ~= y then
        return if oldest then x < y else x > y
      end
      return a.session_id < b.session_id
    end
  end
  table.sort(need, by(true))
  table.sort(active, by(false))
  table.sort(dormant, by(false))
  local all = {}
  for _, group in { here, need, active, dormant } do
    for _, info in group do
      table.insert(all, info)
    end
  end
  return all, #here > 0, #need
end

local function agent_row(sid: string, agent, depth: number)
  local live = agent.state == "running" or agent.state == "waiting"
  local now
  if agent.state == "waiting" then
    now = asks(agent.action)
  elseif live then
    now = if agent.action then doing(agent.action) else { s("starting", "t3") }
  elseif agent.state == "failed" then
    now = { s(agent.result or "failed", "err") }
  else
    now = { s(agent.result or "done", "t3") }
  end
  local g = if agent.state == "running" then motion.span("⠋", "agent", "spinner")
    elseif agent.state == "waiting" then s("◆", "accent", { bold = true })
    elseif agent.state == "done" then s("✓", "ok")
    else s("×", "err")
  return {
    id = "a:" .. sid .. ":" .. agent.id,
    depth = depth,
    glyph = g,
    cells = {
      name = { s(agent.name, if live then "t1" else "t2") },
      now = now,
      time = { ago_ms = if live then agent.started_at else (agent.ended_at or agent.started_at) },
    },
  }
end

-- The rows of the list window `window` shows, and the row to start on.
local function threads_rows(ctx)
  local state = lists[ctx.window or 0] or { unfolded = {} }
  local here_key = if ctx.session then ctx.session:key() else nil
  local all, has_here, need = ordered_threads(here_key)
  local rows = {}
  local selected = nil
  local after_here = nil
  for i, info in all do
    local sid = info.session_id
    local here = has_here and i == 1
    local name = if info.background then info.background.name
      elseif info.title ~= "" then info.title
      else nil
    local row = {
      id = "t:" .. sid,
      mark = if here then s("▶", "accent") else nil,
      glyph = thread_glyph(info),
      dim = info.dormant,
      cells = {
        name = { if name then s(name, if here then "t0b" else "t1", { bold = here }) else s("new chat", "t3") },
        where = where(info, here),
        now = thread_now(info),
        time = { ago_ms = info.since_ms or 0 },
      },
    }
    table.insert(rows, row)
    if selected == nil and need > 0 and needs_you(info, here) then
      selected = row.id
    end
    if after_here == nil and has_here and i == 2 then
      after_here = row.id
    end
    -- A dormant thread runs nothing: no agents.
    local session = if info.dormant then nil else h7.session(sid)
    if session then
      local done, failed, finished = 0, 0, {}
      local agents = session:agents()
      table.sort(agents, function(a, b)
        return a.n < b.n
      end)
      for _, agent in agents do
        if agent.state == "running" or agent.state == "waiting" then
          table.insert(rows, agent_row(sid, agent, 1))
        else
          table.insert(finished, agent)
          if agent.state == "done" then
            done += 1
          else
            failed += 1
          end
        end
      end
      if #finished > 0 then
        local open = state.unfolded[sid] == true
        local name = { s(done .. " done", "t2") }
        if failed > 0 then
          table.insert(name, s(" · ", "t4"))
          table.insert(name, s(failed .. " failed", "err"))
        end
        if open then
          table.insert(name, s(" ▾", "t3"))
        end
        table.insert(rows, { id = "f:" .. sid, depth = 1, glyph = s("✓", "ok"), cells = { name = name } })
        if open then
          for _, agent in finished do
            table.insert(rows, agent_row(sid, agent, 2))
          end
        end
      end
    end
  end
  if selected == nil then
    selected = after_here or (if rows[1] then rows[1].id else nil)
  end
  return rows, selected
end

local threads_key

local function draw_threads(ctx)
  local window = ctx.window or 0
  lists[window] = lists[window] or { unfolded = {} }
  local rows, selected = threads_rows(ctx)
  ctx.list("threads", {
    title = "threads",
    columns = COLUMNS,
    rows = rows,
    selected = selected,
    keys = HINTS,
    empty = "no threads yet: ctrl+r opens a chat",
    transition = motion.transition("fade", "fast", { first_only = true }),
  }, threads_key)
end

-- Draws every open list again, once, a moment after a change.
local function redraw_soon()
  if pending or next(lists) == nil then
    return
  end
  pending = h7.after(REDRAW_MS, function()
    pending = nil
    for window in lists do
      if not h7.window(window, draw_threads) then
        lists[window] = nil
      end
    end
  end)
end

local function find_thread(sid: string)
  for _, info in h7.sessions() do
    if info.session_id == sid then
      return info
    end
  end
  return nil
end

local function close_list(ctx)
  lists[ctx.window or 0] = nil
  ctx.close("threads")
end

threads_key = function(key, ctx)
  local window = ctx.window or 0
  -- the window closed it itself (ctrl+c): it is gone there
  if key == "close" then
    lists[window] = nil
    return
  end
  if key == "esc" or key == "ctrl+b" or key == "q" then
    close_list(ctx)
    return
  end
  if key ~= "enter" or not ctx.row then
    return
  end
  local state = lists[window] or { unfolded = {} }
  lists[window] = state
  local here_key = if ctx.session then ctx.session:key() else nil
  local kind, sid, rest = string.match(ctx.row, "^(%a):([^:]+):?(.*)$")
  local info = if sid then find_thread(sid) else nil
  if not info then
    ctx.notify("that thread is gone")
    draw_threads(ctx)
    return
  end
  local here = here_key ~= nil and info.key == here_key
  if kind == "f" then
    state.unfolded[sid] = if state.unfolded[sid] then nil else true
    draw_threads(ctx)
  elseif kind == "t" then
    close_list(ctx)
    if not here then
      ctx.action("open_session", sid)
    end
  elseif kind == "a" then
    local session = h7.session(sid)
    local found = false
    for _, agent in (if session then session:agents() else {}) do
      found = found or agent.id == rest
    end
    if not found then
      ctx.notify("that agent is gone")
      draw_threads(ctx)
      return
    end
    close_list(ctx)
    if here then
      ctx.action("open_agent", rest, { back = "ctrl+b" })
    else
      ctx.action("open_agent", rest, { session_id = sid, back = "ctrl+b" })
    end
  end
end

h7.key("ctrl+b", "threads", draw_threads)

-- Open lists follow every thread: one opened, closed, moved between
-- windows, at work, asking, its agents.
h7.on("*", redraw_soon)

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
