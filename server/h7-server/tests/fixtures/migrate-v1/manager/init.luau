--! permissions: manage
-- /plugins: the plugin manager.
--
--   Installed  every plugin: its state (loaded, lazy, off, ...), version,
--              load time and what it does
--   Browse     the registry's plugins: enter composes /plugin install
--   Updates    installed plugins with a newer version, and its notes:
--              enter shows the notes, u composes /plugin update <name>,
--              U /plugin update (all)
--   Profile    what each costs since H7 started: load time, calls, the
--              slowest and the 95th percentile, errors and overruns
--   Problems   only what is wrong: plugins that did not load, are off or
--              blocked, and those with errors or overruns since H7 started
--
--   tab    next view          enter  the plugin's log
--   h      its health: H7's checks and the plugin's own health()
--   o      (Profile) sort by load, total time, p95 or problems
--   d      turn it on or off (the plugins reload; the list closes)
--   s      its settings (/plugin settings)
--   r      read again         esc    close
--
-- It reads and changes plugins with h7.plugins (the manage permission,
-- which only H7's own plugins have unless you allow one from a shell).
--
-- A plugin's log and health open over the list; esc goes back to it.
--
-- H7 installs this file as <h7-home>/scripts/manager/init.luau; edit or
-- remove it there.

local KEY = "plugins"
local LOG_KEY = "plugins.log"
local HEALTH_KEY = "plugins.health"
local LEVELS = { error = { "✗", "err" }, warn = { "!", "warn" }, info = { "·", "t2" } }
local NOTES_KEY = "plugins.notes"
local VIEWS = { "installed", "browse", "updates", "profile", "problems" }
local TITLES = {
  installed = "Installed",
  browse = "Browse",
  updates = "Updates",
  profile = "Profile",
  problems = "Problems",
}

-- Each state: its order in the list, its glyph and colour.
local STATES = {
  failed = { 1, "✗", "err" },
  blocked = { 2, "✗", "err" },
  unreadable = { 3, "✗", "err" },
  off = { 4, "!", "warn" },
  loaded = { 5, "●", "ok" },
  lazy = { 6, "○", "t2" },
  waiting = { 7, "○", "t3" },
  disabled = { 8, "–", "t3" },
}

local INSTALLED = {
  { key = "name", min = 10, max = 18 },
  { key = "version", min = 5, max = 9, drop = 3 },
  { key = "state", min = 7, max = 10 },
  { key = "load", min = 6, align = "right", drop = 2 },
  { key = "about", min = 10, flex = true, drop = 1 },
}
local PROFILE = {
  { key = "name", min = 10, max = 18 },
  { key = "load", min = 7, align = "right" },
  { key = "calls", min = 5, align = "right" },
  { key = "p95", min = 6, align = "right", drop = 2 },
  { key = "max", min = 6, align = "right", drop = 1 },
  { key = "bar", min = 6, flex = true, drop = 3 },
  { key = "problems", min = 16, align = "right", drop = 4 },
}

local PROBLEMS = {
  { key = "name", min = 10, max = 18 },
  { key = "state", min = 7, max = 10 },
  { key = "problem", min = 10, flex = true },
}

local BROWSE = {
  { key = "name", min = 10, max = 18 },
  { key = "version", min = 5, max = 9 },
  { key = "mark", min = 9, max = 11, drop = 2 },
  { key = "about", min = 10, flex = true, drop = 1 },
}
local UPDATES = {
  { key = "name", min = 10, max = 18 },
  { key = "change", min = 17, max = 24 },
  { key = "notes", min = 10, flex = true, drop = 1 },
}

-- What the registry has, read once and again on r: {plugins} or {error};
-- nil before the first read; `reading` while one runs.
local catalog = nil
local reading = false

-- What each window shows: {view, selected}.
local shown: { [number]: any } = {}

local function ms(n: number?): string
  if n == nil then
    return ""
  elseif n >= 1000 then
    return string.format("%.1fs", n / 1000)
  elseif n >= 10 then
    return string.format("%d ms", math.floor(n + 0.5))
  end
  return string.format("%.1f ms", n)
end

local function state_of(p)
  return STATES[p.state] or { 9, "?", "t3" }
end

-- The plugins, problems first, then by name.
local function plugins()
  local list = h7.plugins.list()
  table.sort(list, function(a, b)
    local sa, sb = state_of(a)[1], state_of(b)[1]
    if sa ~= sb then
      return sa < sb
    end
    return a.name < b.name
  end)
  return list
end

-- The calls of every kind, the slowest and the worst p95.
local function totals(cost)
  local calls, worst, p95, over = 0, 0, nil, false
  for _, e in cost.entries do
    calls += e.count
    worst = math.max(worst, e.max_ms)
    if e.p95_ms then
      p95 = math.max(p95 or 0, e.p95_ms)
    elseif e.count > 0 then
      -- H7 gives no p95 past its range (100 ms): it is at least that.
      over = true
      p95 = math.max(p95 or 0, 100)
    end
  end
  return calls, worst, p95, over
end

local function installed_rows(list, stats)
  local rows = {}
  for _, p in list do
    local s = state_of(p)
    local cost = stats[p.name]
    local about = p.why or p.description or ""
    table.insert(rows, {
      id = p.name,
      glyph = { text = s[2], fg = s[3] },
      dim = p.state == "disabled",
      cells = {
        name = p.name,
        version = { { text = p.version or "", fg = "t3" } },
        state = { { text = p.state, fg = s[3] } },
        load = { { text = if cost and p.state == "loaded" then ms(cost.load_ms) else "", fg = "t2" } },
        about = { { text = about, fg = if p.why then "warn" else "t2" } },
      },
    })
  end
  return rows
end

local SORTS = { "load", "total", "p95", "problems" }

local function profile_rows(list, stats, sort)
  local rows, most = {}, 0
  for _, p in list do
    local cost = stats[p.name]
    if cost then
      local calls, worst, p95, over = totals(cost)
      local load = cost.load_ms or 0
      local total = load
      for _, e in cost.entries do
        total += e.total_ms
      end
      most = math.max(most, load + (p95 or 0))
      table.insert(rows, {
        p = p,
        cost = cost,
        calls = calls,
        worst = worst,
        p95 = p95,
        over = over,
        load = load,
        total = total,
        problems = cost.errors + cost.overruns,
      })
    end
  end
  -- The costliest first, by the chosen measure (load by default).
  local by = sort or "load"
  table.sort(rows, function(a, b)
    local x, y = a[by] or 0, b[by] or 0
    if x ~= y then
      return x > y
    end
    return a.p.name < b.p.name
  end)
  local out = {}
  for _, r in rows do
    local problems = r.cost.errors + r.cost.overruns
    table.insert(out, {
      id = r.p.name,
      cells = {
        name = r.p.name,
        load = ms(r.cost.load_ms),
        calls = tostring(r.calls),
        p95 = { { text = (if r.over then "> " else "") .. ms(r.p95), fg = if r.over then "warn" else "t2" } },
        max = { { text = ms(r.worst), fg = "t2" } },
        bar = { len = if most > 0 then (r.load + (r.p95 or 0)) / most else 0 },
        problems = if problems > 0
          then { { text = r.cost.errors .. " err · " .. r.cost.overruns .. " slow", fg = "warn" } }
          else { { text = "", fg = "t3" } },
      },
    })
  end
  return out
end

local function problem_rows(list, stats)
  local rows = {}
  for _, p in list do
    local s = state_of(p)
    local cost = stats[p.name]
    local text
    if s[1] <= 4 then
      text = p.why or ("it is " .. p.state)
    elseif cost and (cost.errors > 0 or cost.overruns > 0) then
      text = cost.errors .. " errors, " .. cost.overruns .. " overruns since H7 started"
    end
    if text then
      table.insert(rows, {
        id = p.name,
        glyph = { text = s[2], fg = s[3] },
        cells = {
          name = p.name,
          state = { { text = p.state, fg = s[3] } },
          problem = { { text = text, fg = if s[1] <= 3 then "err" else "warn" } },
        },
      })
    end
  end
  return rows
end

-- The registry's plugins, by name.
local function catalog_rows(view)
  if catalog == nil or catalog.error then
    return {}
  end
  local rows = {}
  for _, p in catalog.plugins do
    -- What `/plugin update` would change, as the installer says: a
    -- registry plugin whose files differ (a default updates with H7).
    local newer = p.update == true
    if view == "browse" then
      local mark, fg = "", "t3"
      if p.installed then
        mark, fg = if newer then "update" else "installed", if newer then "warn" else "ok"
      elseif p.default then
        mark = "default"
      end
      table.insert(rows, {
        id = p.name,
        glyph = if p.installed then { text = "●", fg = fg } else { text = "○", fg = "t3" },
        cells = {
          name = p.name,
          version = { { text = p.version, fg = "t3" } },
          mark = { { text = mark, fg = fg } },
          about = { { text = p.description or "", fg = "t2" } },
        },
      })
    elseif newer then
      local first = string.match(p.notes or "", "^%s*(.-)%s*\n") or p.notes or ""
      first = string.gsub(first, "^[-*#%s]+", "")
      table.insert(rows, {
        id = p.name,
        glyph = { text = "↑", fg = "warn" },
        cells = {
          name = p.name,
          change = {
            {
              text = if p.installed == p.version then p.version .. " rebuilt" else p.installed .. " → " .. p.version,
              fg = "warn",
            },
          },
          notes = {
            {
              text = (if p.edited then "(edited) " else "") .. (if p.pinned then "(pinned) " else "") .. first,
              fg = "t2",
            },
          },
        },
      })
    end
  end
  return rows
end

local function catalog_entry(name: string)
  for _, p in (catalog and catalog.plugins) or {} do
    if p.name == name then
      return p
    end
  end
  return nil
end

local draw

-- Reads the registry (off the plugin thread: it may fetch it) and draws
-- the windows that show Browse or Updates again with the answer.
local function read_catalog()
  if reading then
    return
  end
  reading = true
  local ok, err = pcall(h7.plugins.registry, function(found)
    reading = false
    catalog = found
    for window, view in shown do
      if view.view == "browse" or view.view == "updates" then
        h7.window(window, function(w)
          draw(w, view)
        end)
      end
    end
  end)
  if not ok then
    reading = false
    catalog = { error = tostring(err) }
  end
end

local function notes_of(ctx, p)
  local rows = {}
  local i = 0
  -- Lines wrap at 90 cells, at a space when there is one: a list row
  -- does not scroll sideways.
  for line in string.gmatch((p.notes or "no notes") .. "\n", "(.-)\n") do
    repeat
      local piece = line
      if utf8.len(line) and utf8.len(line) > 90 then
        local cut = utf8.offset(line, 91) - 1
        local space = string.find(string.sub(line, 1, cut), " [^ ]*$")
        cut = if space and space > 20 then space else cut
        piece = string.sub(line, 1, cut)
        line = string.gsub(string.sub(line, cut + 1), "^ +", "")
      else
        line = ""
      end
      i += 1
      table.insert(rows, { id = tostring(i), cells = { line = piece } })
    until line == ""
  end
  ctx.list(NOTES_KEY, {
    title = p.name .. " " .. p.version .. " · notes",
    columns = { { key = "line", min = 20, flex = true } },
    rows = rows,
    keys = { { "u", "update" }, { "esc", "back" } },
    empty = "no notes",
  }, function(key, c)
    if key == "esc" or key == "q" then
      c.close(NOTES_KEY)
    elseif key == "u" then
      c.close(NOTES_KEY)
      c.close(KEY)
      shown[c.window or 0] = nil
      c.action("compose", "/plugin update " .. p.name)
    end
  end)
end

local key_of

-- A row's words: its name and every cell's text, lower case.
local function row_text(row): string
  local parts = { row.id }
  for _, cell in row.cells do
    if type(cell) == "string" then
      table.insert(parts, cell)
    elseif type(cell) == "table" then
      for _, span in cell do
        if type(span) == "table" and type(span.text) == "string" then
          table.insert(parts, span.text)
        end
      end
    end
  end
  return string.lower(table.concat(parts, " "))
end

-- The rows with every word of `find` in them (any case); all without.
local function only_matching(rows, find: string?)
  if find == nil or find == "" then
    return rows
  end
  local words = {}
  for word in string.gmatch(string.lower(find), "%S+") do
    table.insert(words, word)
  end
  local out = {}
  for _, row in rows do
    local text = row_text(row)
    local all = true
    for _, word in words do
      if not string.find(text, word, 1, true) then
        all = false
        break
      end
    end
    if all then
      table.insert(out, row)
    end
  end
  return out
end

draw = function(ctx, view)
  local list = plugins()
  local stats = h7.plugins.stats()
  local tabs = {}
  for _, v in VIEWS do
    table.insert(tabs, if v == view.view then "[" .. TITLES[v] .. "]" else TITLES[v])
  end
  local loaded, problems = 0, 0
  for _, p in list do
    if p.state == "loaded" or p.state == "lazy" then
      loaded += 1
    elseif state_of(p)[1] <= 4 then
      problems += 1
    end
  end
  local title = "plugins · " .. table.concat(tabs, "  ") .. " · " .. #list .. " installed"
  if problems > 0 then
    title ..= " · " .. problems .. (if problems == 1 then " problem" else " problems")
  end
  local spec = {
    title = title,
    selected = view.selected,
    keys = {
      { "tab", "view" },
      { "enter", "log" },
      { "h", "health" },
      { "d", "on/off" },
      { "s", "settings" },
      { "r", "refresh" },
      { "esc", "close" },
    },
  }
  if view.view == "browse" or view.view == "updates" then
    if catalog == nil then
      read_catalog()
    end
    spec.columns = if view.view == "browse" then BROWSE else UPDATES
    spec.rows = catalog_rows(view.view)
    if view.view == "browse" then
      spec.keys = { { "tab", "view" }, { "enter", "install" }, { "r", "read again" }, { "esc", "close" } }
      spec.empty = "the registry has no plugins"
    else
      spec.keys = {
        { "tab", "view" },
        { "enter", "notes" },
        { "u", "update" },
        { "U", "update all" },
        { "r", "read again" },
        { "esc", "close" },
      }
      spec.empty = "every plugin is up to date"
    end
    if catalog == nil or reading then
      spec.empty = "reading the registry…"
    elseif catalog.error then
      spec.empty = "the registry: " .. catalog.error
    end
  elseif view.view == "profile" then
    spec.columns = PROFILE
    spec.rows = profile_rows(list, stats, view.sort)
    spec.title ..= " · by " .. (view.sort or "load")
    table.insert(spec.keys, 3, { "o", "sort" })
    spec.empty = "nothing has run yet"
  elseif view.view == "problems" then
    spec.columns = PROBLEMS
    spec.rows = problem_rows(list, stats)
    spec.empty = "no problems: every plugin loaded and none has failed since H7 started"
  else
    spec.columns = INSTALLED
    spec.rows = installed_rows(list, stats)
    spec.empty = "no plugins"
  end
  if view.find then
    spec.rows = only_matching(spec.rows, view.find)
    spec.title ..= " · \"" .. view.find .. "\""
    if not (spec.empty or ""):match("^reading") and not (spec.empty or ""):match("^the registry:") then
      spec.empty = "nothing matches \"" .. view.find .. "\""
    end
  end
  table.insert(spec.keys, #spec.keys, { "/", "find" })
  ctx.list(KEY, spec, key_of)
end

local function log_of(ctx, name: string)
  local lines = h7.plugins.log(name, 200)
  local rows = {}
  for i = #lines, 1, -1 do
    table.insert(rows, { id = tostring(i), cells = { line = lines[i] } })
  end
  ctx.list(LOG_KEY, {
    title = name .. " · log (newest first)",
    columns = { { key = "line", min = 20, flex = true } },
    rows = rows,
    keys = { { "esc", "back" } },
    empty = "nothing logged since H7 started",
  }, function(key, c)
    if key == "esc" or key == "q" then
      c.close(LOG_KEY)
    end
  end)
end

local function health_of(report, c)
  local rows = {}
  if report.error then
    table.insert(rows, { id = "1", glyph = { text = "✗", fg = "err" }, cells = { text = report.error } })
  end
  -- Problems first, then what passed.
  local checks = report.checks or {}
  local order = { error = 1, warn = 2, info = 3 }
  local sorted = table.clone(checks)
  table.sort(sorted, function(a, b)
    return (order[a.level or ""] or 4) < (order[b.level or ""] or 4)
  end)
  for i, check in sorted do
    local look = LEVELS[check.level or ""] or { "✓", "ok" }
    local text = check.text
    if check.code then
      text ..= "  [" .. check.code .. "]"
    end
    table.insert(rows, { id = tostring(i), glyph = { text = look[1], fg = look[2] }, cells = { text = text } })
  end
  c.list(HEALTH_KEY, {
    title = report.name .. " · health",
    columns = { { key = "text", min = 20, flex = true } },
    rows = rows,
    keys = { { "esc", "back" } },
    empty = "nothing to check",
  }, function(key, k)
    if key == "esc" or key == "q" then
      k.close(HEALTH_KEY)
    end
  end)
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
    ctx.close(KEY)
    return
  end
  if not view then
    return
  end
  if ctx.row then
    view.selected = ctx.row
  end
  if key == "/" then
    -- The words go on the command line: /plugins <view> <words>.
    shown[window] = nil
    ctx.close(KEY)
    ctx.action("compose", "/plugins " .. view.view .. " " .. (view.find or ""))
    return
  end
  if key == "tab" or key == "shift+tab" then
    local at = table.find(VIEWS, view.view) or 1
    local step = if key == "tab" then 1 else #VIEWS - 1
    view.view = VIEWS[(at - 1 + step) % #VIEWS + 1]
    draw(ctx, view)
  elseif key == "r" then
    if view.view == "browse" or view.view == "updates" then
      catalog = nil
    end
    draw(ctx, view)
  elseif view.view == "browse" or view.view == "updates" then
    local p = ctx.row and catalog_entry(ctx.row)
    local function compose(text)
      shown[window] = nil
      ctx.close(KEY)
      ctx.action("compose", text)
    end
    if key == "U" and view.view == "updates" then
      compose("/plugin update")
    elseif p == nil then
      return
    elseif key == "enter" and view.view == "browse" then
      if p.update then
        ctx.notify(p.name .. " " .. p.installed .. " is installed; Updates has " .. p.version)
      elseif p.installed then
        ctx.notify(p.name .. " is installed (" .. p.installed .. ")")
      else
        compose("/plugin install " .. p.name)
      end
    elseif key == "enter" then
      notes_of(ctx, p)
    elseif key == "u" and view.view == "updates" then
      compose("/plugin update " .. p.name)
    end
  elseif key == "o" and view.view == "profile" then
    local at = table.find(SORTS, view.sort or "load") or 1
    view.sort = SORTS[at % #SORTS + 1]
    draw(ctx, view)
  elseif key == "enter" and ctx.row then
    log_of(ctx, ctx.row)
  elseif key == "h" and ctx.row then
    -- The checks run after this key, between entry points; the answer
    -- goes back to this window.
    -- A window closed meanwhile gets nothing.
    h7.plugins.health(ctx.row, function(report)
      h7.window(window, function(w)
        health_of(report, w)
      end)
    end)
  elseif key == "s" and ctx.row then
    -- The list closes so the input with the command shows.
    shown[window] = nil
    ctx.close(KEY)
    ctx.action("compose", "/plugin settings " .. ctx.row)
  elseif key == "d" and ctx.row then
    local target
    for _, p in h7.plugins.list() do
      if p.name == ctx.row then
        target = p
      end
    end
    if target == nil then
      return
    end
    if target.name == "manager" then
      ctx.notify("plugins: the manager does not turn itself off; /plugin remove manager does", "warn")
      return
    end
    local on = target.state == "disabled"
    -- A refusal (builtin, a name H7 cannot write) is said, not raised.
    local ok, err = pcall(h7.plugins.enable, target.name, on)
    if not ok then
      ctx.notify("plugins: " .. tostring(err), "warn")
      return
    end
    -- The plugins load again with it, this one too: the list closes
    -- rather than wait on a view the new runtime does not have.
    shown[window] = nil
    ctx.close(KEY)
    ctx.notify(
      (if on then target.name .. " turned on" else target.name .. " turned off (plugins.disabled)")
        .. "; /plugins shows it once the plugins reload"
    )
  end
end

local USAGE = "The plugin manager: /plugins [installed|browse|updates|profile|problems] [words to find]"

h7.command("plugins", USAGE, function(args, ctx)
  local window = ctx.window or 0
  local view = { view = "installed" }
  local rest = string.match(args or "", "^%s*(.-)%s*$") or ""
  local first, after = string.match(rest, "^(%S+)%s*(.*)$")
  if first and TITLES[string.lower(first)] then
    view.view = string.lower(first)
    rest = after
  end
  if rest ~= "" then
    view.find = rest
  end
  -- Without the manage permission (an edited copy is no longer H7's
  -- own), say how to get it rather than fail.
  local ok, err = pcall(draw, ctx, view)
  if not ok then
    ctx.notify("plugins: " .. tostring(err), "warn")
    return
  end
  shown[window] = view
end)
