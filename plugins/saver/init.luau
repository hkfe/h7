-- The screensaver: after five idle minutes, Conway's Game of Life fills
-- the window in braille dots (each character is 2 by 4 cells), tinted
-- ember and brighter towards the middle, three generations a second. Every
-- 120 generations it fades out and starts again from a new seed. A caption
-- says how the sessions are doing, after sparkle's star twinkling (the
-- motion `twinkle` preset). Any key goes back.
--
-- The server works out each generation; the TUI dissolves one into the
-- next, dot by dot, over a generation (the motion plugin's `generation`),
-- so it moves continuously. With `motion.reduced` it shows one still
-- frame, and after half an hour it stops on one.
--
-- It runs on the plugin thread every other plugin shares, so it works out
-- at most 120 by 40 characters; a larger window repeats them (the grid
-- wraps around, so the copies meet without a seam).
--
-- Turn it off with `plugins.disabled = ["saver"]` in config.toml.

local motion = h7.require("motion")

local GENERATIONS = 120
local FADE = 6
local TINT = { "#4a2412", "#7a3a18", "#a04c1c" }
local BG = "#0c0c0c"

-- The most characters simulated, across and down.
local MAX_COLUMNS, MAX_ROWS = 120, 40
-- Seconds of ticking before it holds a still frame.
local STILL_AFTER = 30 * 60

-- `cells` and `spare` are the two generations, reused; `sim_columns` by
-- `sim_rows` characters are simulated, `columns` by `rows` shown.
local life = {
  cells = {},
  spare = {},
  w = 0,
  h = 0,
  gen = 0,
  columns = 0,
  rows = 0,
  sim_columns = 0,
  sim_rows = 0,
  started = 0,
}

local function hex(c: string)
  return tonumber(string.sub(c, 2, 3), 16), tonumber(string.sub(c, 4, 5), 16), tonumber(string.sub(c, 6, 7), 16)
end

local function mix(a: string, b: string, t: number): string
  local ar, ag, ab = hex(a)
  local br, bg, bb = hex(b)
  local function m(x, y)
    return math.floor(x + (y - x) * t + 0.5)
  end
  return string.format("#%02x%02x%02x", m(ar, br), m(ag, bg), m(ab, bb))
end

local function grad(v: number): string
  v = math.clamp(v, 0, 1) * (#TINT - 1)
  local i = math.min(#TINT - 2, math.floor(v))
  return mix(TINT[i + 1], TINT[i + 2], v - i)
end

local function seed()
  local w, h = life.w, life.h
  local cells = table.create(w * h, 0)
  local phase = math.random() * 6.28
  for y = 0, h - 1 do
    for x = 0, w - 1 do
      local blob = 0.5 + 0.5 * math.sin(x / 17 + phase) * math.cos(y / 11)
      if math.random() < 0.34 * blob then
        cells[y * w + x + 1] = 1
      end
    end
  end
  life.cells = cells
  if #life.spare ~= w * h then
    life.spare = table.create(w * h, 0)
  end
  life.gen = 0
end

local function step()
  local w, h, cells = life.w, life.h, life.cells
  local nxt = life.spare
  for y = 0, h - 1 do
    local up = ((y - 1) % h) * w
    local mid = y * w
    local down = ((y + 1) % h) * w
    for x = 0, w - 1 do
      local l = (x - 1) % w + 1
      local c = x + 1
      local r = (x + 1) % w + 1
      local n = cells[up + l] + cells[up + c] + cells[up + r] + cells[mid + l] + cells[mid + r]
        + cells[down + l] + cells[down + c] + cells[down + r]
      nxt[mid + c] = if n == 3 or (n == 2 and cells[mid + c] == 1) then 1 else 0
    end
  end
  life.spare = cells
  life.cells = nxt
end

local DOTS = { { 0x01, 0x08 }, { 0x02, 0x10 }, { 0x04, 0x20 }, { 0x40, 0x80 } }

-- One simulated row of characters: braille for live cells, spaces
-- elsewhere.
local function sim_chars(row: number)
  local w, cells = life.w, life.cells
  local out = table.create(life.sim_columns, " ")
  for col = 0, life.sim_columns - 1 do
    local bits = 0
    for dy = 0, 3 do
      local base = (row * 4 + dy) * w + col * 2 + 1
      if cells[base] == 1 then
        bits += DOTS[dy + 1][1]
      end
      if cells[base + 1] == 1 then
        bits += DOTS[dy + 1][2]
      end
    end
    if bits > 0 then
      out[col + 1] = utf8.char(0x2800 + bits)
    end
  end
  return out
end

-- One row of the window, the simulated rows and columns repeated.
local function chars(row: number, sims)
  local i = row % life.sim_rows + 1
  local sim = sims[i]
  if not sim then
    sim = sim_chars(i - 1)
    sims[i] = sim
  end
  if life.columns == life.sim_columns then
    return sim
  end
  local out = table.create(life.columns, " ")
  local n = life.sim_columns
  for col = 0, life.columns - 1 do
    out[col + 1] = sim[col % n + 1]
  end
  return out
end

local function caption()
  local sessions = h7.sessions()
  local running, waiting = 0, 0
  for _, session in sessions do
    if session.waiting then
      waiting += 1
    elseif session.busy then
      running += 1
    end
  end
  local n = #sessions
  local star = if motion.reduced then { text = "*", fg = "gold" } else motion.span("*", "gold", "twinkle")
  return {
    star,
    { text = " " },
    { text = "h7", fg = "accent", bold = true },
    { text = " · ", fg = "t4" },
    { text = n .. (if n == 1 then " session" else " sessions"), fg = "t2" },
    { text = " · ", fg = "t4" },
    { text = running .. " running", fg = "run" },
    { text = " · ", fg = "t4" },
    { text = waiting .. " waiting", fg = "accent" },
    { text = " · ", fg = "t4" },
    { text = "any key", fg = "t3" },
  }
end

local function draw(ctx)
  local columns, rows = life.columns, life.rows
  local fade = motion.ease("sine", math.min(1, (life.gen + 1) / FADE, (GENERATIONS - life.gen) / FADE))
  local words = caption()
  local cw = 0
  for _, span in words do
    cw += utf8.len(span.text) or 0
  end
  local mid = rows // 2
  local c0 = (columns - cw) // 2
  local lines = {}
  local sims = {}
  for r = 0, rows - 1 do
    local v = 1 - math.abs(r - rows / 2) / (rows / 2)
    local fg = mix(BG, grad(v), 0.25 + 0.75 * fade)
    local row = chars(r, sims)
    if r >= mid - 1 and r <= mid + 1 then
      -- a cleared box around the caption
      local a, b = math.max(1, c0 - 2), math.min(columns, c0 + cw + 3)
      local line = { { text = table.concat(row, "", 1, a - 1), fg = fg } }
      if r == mid then
        table.insert(line, { text = string.rep(" ", c0 + 1 - a) })
        for _, span in words do
          table.insert(line, span)
        end
        table.insert(line, { text = string.rep(" ", b - (c0 + cw)) })
      else
        table.insert(line, { text = string.rep(" ", b - a + 1) })
      end
      if b < columns then
        table.insert(line, { text = table.concat(row, "", b + 1, columns), fg = fg })
      end
      table.insert(lines, line)
    else
      table.insert(lines, { { text = table.concat(row), fg = fg } })
    end
  end
  local still = motion.reduced or os.time() - life.started >= STILL_AFTER
  ctx.screen("saver", lines, {
    tick_ms = if still then nil else motion.ms("generation"),
    -- linear: generations chain into one another at an even pace
    transition = motion.transition("dissolve", "generation", { ease = "linear" }),
    on_key = function(key, ctx)
      if key ~= "tick" then
        ctx.close("saver")
        return
      end
      life.gen += 1
      if life.gen >= GENERATIONS then
        seed()
      else
        step()
      end
      draw(ctx)
    end,
  })
end

h7.key("idle", "screensaver", function(ctx)
  life.columns = if ctx.size and ctx.size.columns > 0 then ctx.size.columns else 80
  life.rows = if ctx.size and ctx.size.rows > 0 then ctx.size.rows else 24
  life.sim_columns = math.min(life.columns, MAX_COLUMNS)
  life.sim_rows = math.min(life.rows, MAX_ROWS)
  life.w, life.h = life.sim_columns * 2, life.sim_rows * 4
  life.started = os.time()
  seed()
  -- a few generations first, so the first frame is already organic
  for _ = 1, 4 do
    step()
  end
  draw(ctx)
end, { after_ms = 300000 })
