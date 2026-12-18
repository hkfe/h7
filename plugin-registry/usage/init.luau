--! permissions: history
-- /usage [days]: the tokens Claude used in the last `days` days (30 if
-- not given), by day or by model, each with a bar and an estimated cost.
--
-- Tokens come from Claude's own chat files (h7.history.usage), so a reply
-- counts once whichever window or tool it came from. The first time, H7
-- asks whether this plugin may read your chats. Costs are estimates from
-- usage/prices.luau (list prices; a subscription is not billed by the
-- token) and are marked "est."; a model without a price shows "?".
--
--   tab    by day / by model
--   r      read again
--   esc    close
--
-- H7 installs this file as <h7-home>/scripts/usage/init.luau; edit or
-- remove it there.

local prices = h7.require("usage/prices")

local DAY_MS = 86400000
local DEFAULT_DAYS = 30
local MAX_DAYS = 3650

local COLUMNS = {
  { key = "name", min = 10, max = 26 },
  { key = "bar", min = 8, flex = true, drop = 2 },
  { key = "tokens", min = 7, align = "right" },
  { key = "cost", min = 11, align = "right", drop = 1 },
}
local HINTS = { { "tab", "by day / by model" }, { "r", "read again" }, { "esc", "close" } }

-- What each window shows: {days, rows, by}. Nothing shows until the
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

-- "est. $1.23"; "est. $1.23+" when some of it has no price; "?" for none.
local function money(group): string
  if group.priced == 0 then
    return "?"
  end
  local text = "est. $" .. string.format("%.2f", group.cost)
  if group.priced < group.rows then
    text ..= "+"
  end
  return text
end

-- The rows summed by `key`: {name, tokens, cost, priced, rows} each.
local function rollup(rows, key)
  local by, groups = {}, {}
  for _, row in rows do
    local name = key(row)
    local group = by[name]
    if not group then
      group = { name = name, tokens = 0, cost = 0, priced = 0, rows = 0 }
      by[name] = group
      table.insert(groups, group)
    end
    group.tokens += total(row)
    group.rows += 1
    local cost = prices.cost(row)
    if cost then
      group.cost += cost
      group.priced += 1
    end
  end
  return groups
end

local function groups_of(view)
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
  -- Newest day first.
  table.sort(groups, function(a, b)
    return a.name > b.name
  end)
  return groups
end

local key_of

local function draw(ctx, view)
  local title = "usage · " .. view.days .. (if view.days == 1 then " day" else " days")
  local rows = {}
  do
    local groups = groups_of(view)
    local most, tokens, all = 0, 0, { cost = 0, priced = 0, rows = 0 }
    for _, group in groups do
      most = math.max(most, group.tokens)
      tokens += group.tokens
      all.cost += group.cost
      all.priced += group.priced
      all.rows += group.rows
    end
    for _, group in groups do
      table.insert(rows, {
        id = group.name,
        cells = {
          name = group.name,
          bar = { len = if most > 0 then group.tokens / most else 0 },
          tokens = short(group.tokens),
          cost = { { text = money(group), fg = "t3" } },
        },
      })
    end
    title ..= " · by " .. view.by
    if #groups > 0 then
      title ..= " · " .. short(tokens) .. " tokens · " .. money(all)
    end
  end
  ctx.list("usage", {
    title = title,
    columns = COLUMNS,
    rows = rows,
    keys = HINTS,
    empty = "no replies from Claude in these days",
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
  if key == "esc" or key == "q" then
    shown[window] = nil
    ctx.close("usage")
    return
  end
  if not view then
    return
  end
  if key == "tab" then
    view.by = if view.by == "day" then "model" else "day"
    if view.rows then
      draw(ctx, view)
    end
  elseif key == "r" and view.rows and not reading then
    read(window, ctx)
  end
end

h7.command("usage", "Tokens Claude used, by day and model: /usage [days]", function(args, ctx)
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
