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
-- ctrl+t: the plan in a box: the main agent's todos, each subagent under
-- the todo it took (the one in progress when it started), the others
-- under "other agents". Enter opens an agent; esc there comes back.
--
-- Both are `list` pieces: the window lays it out, cuts the text to
-- its width and counts the times up itself.
--
-- With the groups plugin, threads of one repository (or folder, or tag:
-- /group by) stay together under a heading, each group where its first
-- thread would be, when there are two or more groups.

local motion = h7.require("motion")

-- Whether `key` runs `action` (`agents.threads`) now: its key in
-- config.toml [keys] if the user moved it, else `default`.
local function runs(action, default, key)
  if not h7.keys_for then
    return key == default
  end
  return table.find(h7.keys_for(action), key) ~= nil
end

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

-- ---------------------------------------------------------------- the threads list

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

local function agent_glyph(agent)
  if agent.state == "running" then
    return motion.span("⠋", "agent", "spinner")
  elseif agent.state == "waiting" then
    return s("◆", "accent", { bold = true })
  elseif agent.state == "done" then
    return s("✓", "ok")
  end
  return s("×", "err")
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
  return {
    id = "a:" .. sid .. ":" .. agent.id,
    depth = depth,
    glyph = agent_glyph(agent),
    cells = {
      name = { s(agent.name, if live then "t1" else "t2") },
      now = now,
      time = { ago_ms = if live then agent.started_at else (agent.ended_at or agent.started_at) },
    },
  }
end

-- The threads in groups (the groups plugin), each group where its first
-- thread is: a list of {heading} and {i, info}. Nil without the plugin,
-- with grouping off, or with one group.
local function grouped(all)
  local ok, groups = pcall(h7.require, "groups")
  if not ok or type(groups) ~= "table" or type(groups.group_of) ~= "function" then
    return nil
  end
  local order, by = {}, {}
  for i, info in all do
    local fine, group = pcall(groups.group_of, info)
    if not fine or type(group) ~= "table" or type(group.key) ~= "string" then
      return nil
    end
    local members = by[group.key]
    if not members then
      members = { key = group.key, label = tostring(group.label or group.key), items = {} }
      by[group.key] = members
      table.insert(order, members)
    end
    table.insert(members.items, { i = i, info = info })
  end
  if #order < 2 then
    return nil
  end
  local items = {}
  for _, members in order do
    table.insert(items, { heading = members })
    for _, item in members.items do
      table.insert(items, item)
    end
  end
  return items
end

-- The rows of the list window `window` shows, and the row to start on.
local function threads_rows(ctx)
  local state = lists[ctx.window or 0] or { unfolded = {} }
  local here_key = if ctx.session then ctx.session:key() else nil
  local all, has_here, need = ordered_threads(here_key)
  local items = grouped(all)
  if not items then
    items = {}
    for i, info in all do
      table.insert(items, { i = i, info = info })
    end
  end
  local rows = {}
  local selected = nil
  local after_here = nil
  -- The first thread that needs you in the list's own order (the oldest
  -- wait), whatever group it is shown in.
  if need > 0 then
    for i, info in all do
      if needs_you(info, has_here and i == 1) then
        selected = "t:" .. info.session_id
        break
      end
    end
  end
  for _, item in items do
    if item.heading then
      local n = #item.heading.items
      table.insert(rows, {
        id = "g:" .. item.heading.key,
        heading = true,
        cells = {
          name = { s(item.heading.label, "t2", { bold = true }) },
          where = { s(n .. (if n == 1 then " thread" else " threads"), "t3") },
        },
      })
      continue
    end
    local i, info = item.i, item.info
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
    selected = after_here
  end
  if selected == nil then
    for _, row in rows do
      if not row.heading then
        selected = row.id
        break
      end
    end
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
  if key == "esc" or key == "q" or runs("agents.threads", "ctrl+b", key) then
    close_list(ctx)
    return
  end
  -- A group's heading is not a thread.
  if key ~= "enter" or not ctx.row or string.sub(ctx.row, 1, 2) == "g:" then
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

-- ---------------------------------------------------------------- the plan

-- The windows whose plan is open (window id -> true).
local plans = {}
local plan_pending = nil
local PLAN_COLUMNS = {
  { key = "name", min = 12, flex = true },
  { key = "state", min = 5, max = 6, align = "right", drop = 1 },
  { key = "time", kind = "ago", align = "right", min = 3 },
}
local TODO_GLYPH = {
  completed = { "✓", "ok", "t3" },
  in_progress = { "◆", "accent", "t0" },
  pending = { "○", "t3", "t2" },
}

local function plan_agent(agent)
  local live = agent.state == "running" or agent.state == "waiting"
  local state = if agent.state == "waiting" then s("asks", "accent")
    elseif agent.state == "done" then s("done", "t3")
    elseif agent.state == "failed" then s("failed", "err")
    else nil
  return {
    id = "a:" .. agent.id,
    depth = 1,
    glyph = agent_glyph(agent),
    cells = {
      name = { s(agent.name, if live then "t1" else "t2") },
      state = if state then { state } else {},
      time = { ago_ms = if live then agent.started_at else 0 },
    },
  }
end

local function plan_rows(session)
  local todos = session:todos()
  local agents = session:agents()
  table.sort(agents, function(a, b)
    return a.n < b.n
  end)
  local rows, done, placed = {}, 0, {}
  for i, todo in todos do
    local g = TODO_GLYPH[todo.status] or TODO_GLYPH.pending
    if todo.status == "completed" then
      done += 1
    end
    local text = if todo.status == "in_progress" and todo.active_form then todo.active_form else todo.content
    -- Only agents can be picked: a todo is a heading with its glyph.
    table.insert(rows, { id = "todo:" .. i, heading = true, glyph = s(g[1], g[2]), cells = { name = { s(text, g[3]) } } })
    for _, agent in agents do
      if agent.todo == todo.content and not placed[agent.id] then
        placed[agent.id] = true
        table.insert(rows, plan_agent(agent))
      end
    end
  end
  local others = {}
  for _, agent in agents do
    if not placed[agent.id] then
      table.insert(others, agent)
    end
  end
  if #others > 0 then
    table.insert(rows, { id = "others", heading = true, cells = { name = { s("other agents", "t3") } } })
    for _, agent in others do
      table.insert(rows, plan_agent(agent))
    end
  end
  return rows, done .. "/" .. #todos
end

local plan_key

local function draw_plan(ctx)
  if not ctx.session then
    return
  end
  plans[ctx.window or 0] = true
  local rows, right = plan_rows(ctx.session)
  ctx.list("plan", {
    title = "plan",
    placement = "popup",
    width = 60,
    right = right,
    columns = PLAN_COLUMNS,
    rows = rows,
    keys = { { "↑↓", "move" }, { "enter", "open" }, { "esc", "close" } },
    empty = "no plan yet",
    transition = motion.transition("fade", "fast", { first_only = true }),
  }, plan_key)
end

plan_key = function(key, ctx)
  local window = ctx.window or 0
  if key == "close" then
    plans[window] = nil
    return
  end
  if key == "esc" or key == "q" or runs("agents.plan", "ctrl+t", key) then
    plans[window] = nil
    ctx.close("plan")
    return
  end
  if key ~= "enter" or not ctx.row or not ctx.session then
    return
  end
  local id = string.match(ctx.row, "^a:(.+)$")
  if not id then
    return
  end
  for _, agent in ctx.session:agents() do
    if agent.id == id then
      plans[window] = nil
      ctx.close("plan")
      ctx.action("open_agent", id, { back = "ctrl+t" })
      return
    end
  end
  ctx.notify("that agent is gone")
  draw_plan(ctx)
end

h7.key("ctrl+t", "plan", function(ctx)
  if not ctx.session then
    ctx.notify("open a chat first", "warn")
    return
  end
  draw_plan(ctx)
end)

-- Open plans follow the todos and the agents, once a moment after a burst.
local function follow_plans()
  if plan_pending or next(plans) == nil then
    return
  end
  plan_pending = h7.after(REDRAW_MS, function()
    plan_pending = nil
    for window in plans do
      if not h7.window(window, draw_plan) then
        plans[window] = nil
      end
    end
  end)
end
h7.on("todos", follow_plans)
h7.on("agent", follow_plans)
h7.on("attached", follow_plans)
