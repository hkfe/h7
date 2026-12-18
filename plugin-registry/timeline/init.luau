-- /timeline: where this thread's time went. A row per turn (its first
-- words, a bar and how long it took), and under it the tool calls, the
-- waits for your approval and the subagents it ran. The bars share one
-- time line: the last TURNS turns.
--
-- Turns from before H7 started come from the stored transcript (lines
-- with a time); later ones from what the thread does while this plugin
-- runs. Nothing is written to disk.
--
--   esc    close
--
-- H7 installs this file as <h7-home>/scripts/timeline/init.luau; edit or
-- remove it there.

local TURNS = 12
local KEEP = 50

local COLUMNS = {
  { key = "name", min = 14, max = 40, flex = true },
  { key = "bar", min = 10, flex = true, drop = 2 },
  { key = "took", min = 7, align = "right" },
}
local HINTS = { { "↑↓", "move" }, { "esc", "close" } }

-- Per thread id: its live turns, oldest first. A turn is
-- {start, stop, text, items}; an item is {kind, name, start, stop, id}.
local live: { [string]: any } = {}
-- Per thread id: approval request id -> its item, while it waits.
local waiting: { [string]: any } = {}

-- 41s, 2m05s, 1h03m; "…" while it runs.
local function took(ms: number?): string
  if not ms then
    return "…"
  end
  local s = math.floor(ms / 1000 + 0.5)
  if s < 60 then
    return s .. "s"
  elseif s < 3600 then
    return string.format("%dm%02ds", s // 60, s % 60)
  end
  return string.format("%dh%02dm", s // 3600, (s % 3600) // 60)
end

local function first_words(text: string?): string
  local line = string.match(text or "", "^%s*([^\n]*)") or ""
  return if line == "" then "(no text)" else line
end

local function turns_of(id: string)
  local turns = live[id]
  if not turns then
    turns = {}
    live[id] = turns
  end
  return turns
end

local function current(id: string)
  local turns = live[id]
  local turn = turns and turns[#turns]
  if turn and not turn.stop then
    return turn
  end
  return nil
end

local function start_turn(id: string, at: number, text: string?)
  local turns = turns_of(id)
  local open = current(id)
  if open then
    open.stop = at
  end
  table.insert(turns, { start = at, text = text, items = {} })
  while #turns > KEEP do
    table.remove(turns, 1)
  end
end

-- An item in the open turn (one opens if a call came first).
local function add_item(id: string, item)
  local turn = current(id)
  if not turn then
    start_turn(id, item.start, nil)
    turn = current(id)
  end
  table.insert(turn.items, item)
  return item
end

local function find_item(id: string, kind: string, key: string)
  local turns = live[id]
  if not turns then
    return nil
  end
  for t = #turns, math.max(1, #turns - 2), -1 do
    local items = turns[t].items
    for i = #items, 1, -1 do
      local item = items[i]
      if item.kind == kind and item.id == key then
        return item
      end
    end
  end
  return nil
end

h7.on("user", function(event)
  start_turn(event.session_id, event.at_ms or h7.now_ms(), event.text)
end)

h7.on("tool_call", function(event)
  add_item(event.session_id, { kind = "tool", id = event.id, name = event.name, start = event.at_ms or h7.now_ms() })
end)

h7.on("tool_result", function(event)
  local item = find_item(event.session_id, "tool", event.id)
  if item and not item.stop then
    item.stop = event.at_ms or h7.now_ms()
    item.failed = event.is_error
  end
end)

h7.on("approval_needed", function(event)
  local item = add_item(event.session_id, {
    kind = "wait",
    id = event.request_id,
    name = "waiting for you: " .. event.tool,
    start = event.at_ms or h7.now_ms(),
  })
  waiting[event.session_id] = waiting[event.session_id] or {}
  waiting[event.session_id][event.request_id] = item
end)

local function settled(event)
  local open = waiting[event.session_id]
  local item = open and open[event.request_id]
  if item then
    item.stop = event.at_ms or h7.now_ms()
    open[event.request_id] = nil
  end
end
h7.on("approval_resolved", settled)
h7.on("approval_cancelled", settled)

h7.on("turn_ended", function(event)
  local turn = current(event.session_id)
  if turn then
    turn.stop = event.at_ms or h7.now_ms()
    turn.failed = event.is_error
  end
end)

-- The thread's claude stopped: what still runs ended with it.
h7.on("ended", function(event)
  local at = event.at_ms or h7.now_ms()
  local turn = current(event.session_id)
  if turn then
    turn.stop = at
    for _, item in turn.items do
      item.stop = item.stop or at
    end
  end
  waiting[event.session_id] = nil
end)

local function forget(event)
  live[event.session_id] = nil
  waiting[event.session_id] = nil
end
h7.on("closed", forget)
-- A woken thread read its chat again: its stored transcript now has the
-- turns this plugin saw.
h7.on("woke", forget)

-- Turns from the stored transcript: each user message starts one; its
-- tool calls end at their results.
local function stored(session)
  local turns, calls = {}, {}
  local turn = nil
  for _, entry in session:history() do
    local at = entry.at_ms
    if at then
      if entry.type == "user_message" then
        if turn then
          turn.stop = turn.stop or at
        end
        turn = { start = at, text = entry.text, items = {} }
        table.insert(turns, turn)
      elseif turn then
        turn.stop = at
        if entry.type == "tool_call" then
          local item = { kind = "tool", id = entry.id, name = entry.name, start = at }
          calls[entry.id] = item
          table.insert(turn.items, item)
        elseif entry.type == "tool_result" and calls[entry.id] then
          calls[entry.id].stop = at
          calls[entry.id].failed = entry.is_error
        end
      end
    end
  end
  -- What a stored turn last wrote is when it ended, and a call without
  -- a result ended with its turn.
  for _, t in turns do
    t.stop = t.stop or t.start
    for _, item in t.items do
      item.stop = item.stop or t.stop
    end
  end
  return turns
end

-- The rows: turns (depth 0) and under each its items and the subagents
-- that started in it, each with a bar on the shared time line.
local function rows_of(session, id: string, now: number)
  local turns = {}
  for _, turn in stored(session) do
    table.insert(turns, turn)
  end
  for _, turn in live[id] or {} do
    table.insert(turns, turn)
  end
  while #turns > TURNS do
    table.remove(turns, 1)
  end
  local rows = {}
  if #turns == 0 then
    return rows
  end
  local from = turns[1].start
  local to = now
  local span = math.max(1, to - from)
  local function bar(start: number, stop: number?, fg: string?)
    local a = math.max(0, (start - from) / span)
    local b = math.max(a, ((stop or now) - from) / span)
    return { start = a, len = b - a, style = if fg then { fg = fg } else nil }
  end
  local agents = session:agents()
  for n, turn in turns do
    local stop = turn.stop
    table.insert(rows, {
      id = "t" .. n,
      glyph = if turn.failed then { text = "✗", fg = "err" } else nil,
      cells = {
        name = first_words(turn.text),
        bar = bar(turn.start, stop),
        took = took(if stop then stop - turn.start else nil),
      },
    })
    for k, item in turn.items do
      table.insert(rows, {
        id = "t" .. n .. ":" .. k,
        depth = 1,
        cells = {
          name = item.name,
          bar = bar(item.start, item.stop, if item.kind == "wait" then "yellow" elseif item.failed then "err" else "tool_text"),
          took = took(if item.stop then item.stop - item.start else nil),
        },
      })
    end
    local next_start = if turns[n + 1] then turns[n + 1].start else math.huge
    for _, agent in agents do
      if agent.started_at >= turn.start and agent.started_at < next_start then
        table.insert(rows, {
          id = "t" .. n .. ":a:" .. agent.id,
          depth = 1,
          cells = {
            name = "agent: " .. agent.name,
            bar = bar(agent.started_at, agent.ended_at, "agent"),
            took = took(if agent.ended_at then agent.ended_at - agent.started_at else nil),
          },
        })
      end
    end
  end
  return rows
end

local function on_key(key, ctx)
  if key == "esc" or key == "q" then
    ctx.close("timeline")
  end
end

h7.command("timeline", "This thread's turns, tool calls and waits on a time line", function(_, ctx)
  local session = ctx.session
  local id = session and session:id()
  if not session or not id then
    ctx.notify("timeline: open a thread first", "warn")
    return
  end
  local rows = rows_of(session, id, h7.now_ms())
  ctx.list("timeline", {
    title = "timeline · last " .. TURNS .. " turns",
    columns = COLUMNS,
    rows = rows,
    keys = HINTS,
    empty = "no turns yet",
  }, on_key)
end)
