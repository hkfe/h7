--! permissions: history
-- /usage [days] shows tokens and costs for the last 30 days by default.
--
-- Day and model tokens come from Claude's chat files (h7.history.usage).
-- H7 asks permission to read them the first time. Model costs and days
-- without recorded turns use list prices from usage/prices.luau ("est.",
-- or "?" for an unknown price). Other costs are CLI-reported turn deltas
-- recorded while this plugin runs. A missing delta counts as $0. Days are UTC.
--
-- The thread view shows recorded totals for chats active in these days.
-- Its bars compare costs. Day and model bars compare token counts.
--
--   tab    by day / by model / by thread
--   enter  show a thread's last 50 turns, newest first
--   r      read again
--   esc    back from turns, otherwise close
--   q      close
--
-- H7 installs this file as <h7-home>/scripts/usage/init.luau; edit or
-- remove it there.

local prices = h7.require("usage/prices")
local turns = h7.require("usage/turns")

h7.on("turn_ended", turns.record)

local DAY_MS = 86400000
local DEFAULT_DAYS = 30
local MAX_DAYS = 3650

local COLUMNS = {
  { key = "name", min = 10, max = 26 },
  { key = "bar", min = 8, flex = true, drop = 2 },
  { key = "tokens", min = 7, align = "right" },
  { key = "cost", min = 11, align = "right", drop = 1 },
}
local THREAD_COLUMNS = {
  { key = "name", min = 10, max = 32, flex = true },
  { key = "bar", min = 8, flex = true, drop = 2 },
  { key = "turns", min = 10, align = "right", drop = 3 },
  { key = "tokens", min = 7, align = "right", drop = 1 },
  { key = "cost", min = 9, align = "right" },
}
local TURN_COLUMNS = {
  { key = "time", kind = "ago", min = 5, align = "right" },
  { key = "model", min = 8, flex = true },
  { key = "duration", min = 8, align = "right", drop = 2 },
  { key = "tokens", min = 7, align = "right", drop = 1 },
  { key = "cost", min = 10, align = "right" },
}
local NEXT = { day = "model", model = "thread", thread = "day" }
local HINTS = { { "tab", "by day / model / thread" }, { "r", "read again" }, { "esc", "close" } }
local THREAD_HINTS = { { "enter", "turns" }, table.unpack(HINTS) }
local TURN_HINTS = { { "r", "read again" }, { "esc", "back" } }

-- What each window shows: {days, rows, by, chat}. Nothing shows until the
-- first rows come: H7 may first ask whether this plugin may read the chats.
local shown: { [number]: any } = {}

local function total(row): number
  return row.input_tokens + row.output_tokens + row.cache_creation_tokens + row.cache_read_tokens
end

-- 950, 12.3k, 450k, 1.2M, 3.4B.
local function short(n: number): string
  if n >= 1e9 then
    return string.format("%.1fB", n / 1e9)
  elseif n >= 1e6 then
    return string.format("%.1fM", n / 1e6)
  elseif n >= 1e4 then
    return string.format("%dk", math.floor(n / 1e3 + 0.5))
  elseif n >= 1e3 then
    return string.format("%.1fk", n / 1e3)
  end
  return tostring(math.floor(n))
end

-- A mixed total is still an estimate. Keep track of missing prices too.
local function add_cost(group, cost: number?, estimated: boolean?, partial: boolean?)
  if cost ~= nil then
    group.cost = (group.cost or 0) + cost
  end
  group.estimated = group.estimated or estimated
  group.partial = group.partial or partial or cost == nil
end

local function money(group): string
  if group.cost == nil then
    return "?"
  end
  local text = string.format("$%.2f", group.cost)
  if group.estimated then
    text = "est. " .. text
  end
  if group.partial then
    text ..= "+"
  end
  return text
end

-- The rows summed by day or model.
local function rollup(rows, key)
  local by, groups = {}, {}
  for _, row in rows do
    local name = key(row)
    local group = by[name]
    if not group then
      group = { name = name, tokens = 0 }
      by[name] = group
      table.insert(groups, group)
    end
    group.tokens += total(row)
    add_cost(group, prices.cost(row), true)
  end
  return groups
end

local function groups_of(view)
  if view.by == "thread" then
    return turns.threads(h7.now_ms() - view.days * DAY_MS)
  end
  if view.by == "model" then
    local groups = rollup(view.rows, function(row)
      return row.model
    end)
    table.sort(groups, function(a, b)
      if a.tokens ~= b.tokens then
        return a.tokens > b.tokens
      end
      return a.name < b.name
    end)
    return groups
  end
  local groups = rollup(view.rows, function(row)
    return row.day
  end)
  -- A day's recorded cost replaces its estimate unless it is lower than a
  -- fully priced estimate: then some of that day's turns ran outside H7.
  for _, group in groups do
    local cost = turns.day_cost(group.name)
    if cost ~= nil and (group.cost == nil or group.partial or cost >= group.cost) then
      group.cost, group.estimated, group.partial = cost, false, false
    end
  end
  -- Newest day first.
  table.sort(groups, function(a, b)
    return a.name > b.name
  end)
  return groups
end

local key_of

local function draw_turns(ctx, chat)
  local rows = {}
  for i = #chat.recent, 1, -1 do
    local turn = chat.recent[i]
    table.insert(rows, {
      id = "turn/" .. (chat.turns - #chat.recent + i),
      cells = {
        time = { ago_ms = turn.at_ms },
        model = turn.model,
        duration = if turn.ms < 1000 then turn.ms .. "ms"
          else string.format("%.1fs", turn.ms / 1000),
        tokens = short(turn.input + turn.output),
        cost = string.format("$%.4f", turn.cost),
      },
    })
  end
  ctx.list("usage", {
    title = "usage · " .. chat.name .. " · recent turns",
    columns = TURN_COLUMNS,
    rows = rows,
    selected = rows[1] and rows[1].id,
    keys = TURN_HINTS,
  }, key_of)
end

local function draw(ctx, view, selected: string?)
  if view.chat then
    local chat = turns.chat(view.chat)
    if chat then
      draw_turns(ctx, chat)
      return
    end
    view.chat = nil -- Evicted since the last draw.
  end
  local threads = view.by == "thread"
  local measure = if threads then "cost" else "tokens"
  local groups = groups_of(view)
  local most, tokens, all = 0, 0, {}
  for _, group in groups do
    most = math.max(most, group[measure])
    tokens += group.tokens
    add_cost(all, group.cost, group.estimated, group.partial)
  end
  local rows = {}
  for _, group in groups do
    table.insert(rows, {
      id = group.id or group.name,
      cells = {
        name = group.name,
        bar = { len = if most > 0 then group[measure] / most else 0 },
        turns = if threads then group.turns .. (if group.turns == 1 then " turn" else " turns")
          else nil,
        tokens = short(group.tokens),
        cost = { { text = money(group), fg = "t3" } },
      },
    })
  end
  local title = "usage · " .. view.days .. (if view.days == 1 then " day" else " days")
  title ..= " · by " .. view.by
  if #groups > 0 then
    title ..= " · " .. short(tokens) .. " tokens · " .. money(all)
  end
  ctx.list("usage", {
    title = title,
    columns = if threads then THREAD_COLUMNS else COLUMNS,
    rows = rows,
    selected = selected or (rows[1] and rows[1].id),
    keys = if threads then THREAD_HINTS else HINTS,
    empty = if threads then "no turns recorded yet: costs are kept from now on"
      else "no replies from Claude in these days",
  }, key_of)
end

local function redraw(window: number)
  local view = shown[window]
  if not view then
    return
  end
  if not h7.window(window, function(ctx)
    draw(ctx, view)
  end) then
    shown[window] = nil
  end
end

-- Reads the view's days; the list shows (or changes) when they come.
-- One read at a time: H7 runs one per plugin.
local reading = false

local function read(window: number, ctx)
  local view = shown[window]
  reading = true
  local ok, err = pcall(h7.history.usage, { since_ms = math.max(0, h7.now_ms() - view.days * DAY_MS) }, function(rows, _)
    reading = false
    if shown[window] ~= view then
      return
    end
    if rows.error then
      shown[window] = nil
      h7.window(window, function(c)
        c.close("usage")
        c.notify("usage: " .. rows.error, "warn")
      end)
      return
    end
    view.rows = rows
    redraw(window)
  end)
  if not ok then
    reading = false
    shown[window] = nil
    ctx.close("usage")
    ctx.notify("usage: " .. tostring(err), "warn")
  end
end

key_of = function(key, ctx)
  local window = ctx.window or 0
  local view = shown[window]
  if key == "close" then
    shown[window] = nil
    return
  end
  if key == "esc" and view and view.chat then
    local selected = view.chat
    view.chat = nil
    draw(ctx, view, selected)
    return
  end
  if key == "esc" or key == "q" then
    shown[window] = nil
    ctx.close("usage")
    return
  end
  if not view or not view.rows then
    return
  end
  if key == "tab" and not view.chat then
    view.by = NEXT[view.by]
    draw(ctx, view)
  elseif key == "enter" and view.by == "thread" and not view.chat and ctx.row then
    view.chat = ctx.row
    draw(ctx, view)
  elseif key == "r" then
    if view.by == "thread" then
      draw(ctx, view)
    elseif not reading then
      read(window, ctx)
    end
  end
end

h7.command("usage", "Tokens and costs by day, model and thread: /usage [days]", function(args, ctx)
  local text = string.match(args or "", "^%s*(.-)%s*$")
  local days = DEFAULT_DAYS
  if text ~= "" then
    local n = tonumber(text)
    if not n or n < 1 or n ~= math.floor(n) then
      ctx.notify("usage: give a whole number of days, e.g. /usage 7", "warn")
      return
    end
    days = math.min(n, MAX_DAYS)
  end
  if reading then
    ctx.notify("usage: still reading your chats", "warn")
    return
  end
  local window = ctx.window or 0
  shown[window] = { days = days, by = "day" }
  read(window, ctx)
end)
