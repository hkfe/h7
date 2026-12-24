--!strict
-- The screensaver: after five idle minutes, Conway's Game of Life fills
-- the window in braille dots, ember towards the middle, three generations
-- a second. Every 120 generations it fades out and starts again from a
-- new seed. A caption says how the threads are doing, after sparkle's star
-- twinkling (the motion `twinkle` preset). Any key goes back.
--
-- With reduced motion it shows one still frame, and after half an hour it
-- stops on one.
--
-- Turn it off with `plugins.disabled = ["saver"]` in config.toml.

local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Theme = h7:GetService("Theme")
local Sessions = h7:GetService("Sessions")
local Life = require("./life")

local IDLE_MS = 5 * 60 * 1000
local GENERATION_MS = 333
local GENERATIONS = 120
local FADE = 6
-- What a screen's frame takes of the window: its title row, and a column
-- each side.
local CHROME_ROWS = 1
local CHROME_COLUMNS = 2
-- Milliseconds of ticking before it holds a still frame.
local STILL_AFTER = 30 * 60 * 1000

-- Brighter towards the middle row: the palette's ember, from deep to full.
local function tint(row: number, rows: number): string
	local v = 1 - math.abs(row - rows / 2) / (rows / 2)
	return if v > 0.66 then "accent" elseif v > 0.33 then "accent_dim" else "accent_deep"
end

-- `* h7 · 3 threads · 1 running · 1 waiting · any key`.
local function caption(use: Use): { { Text: string, Color: string, Bold: boolean?, Anim: string? } }
	local running, waiting, n = 0, 0, 0
	for _, session in use(Sessions.All) do
		local state = use(session.State)
		if state ~= "ended" then
			n += 1
		end
		if state == "waiting" then
			waiting += 1
		elseif state == "busy" then
			running += 1
		end
	end
	return {
		-- Reduced motion keeps the star still.
		{ Text = "*", Color = "gold", Anim = if use(Theme.Reduced) then nil else "twinkle" },
		{ Text = " ", Color = "t4" },
		{ Text = "h7", Color = "accent", Bold = true },
		{ Text = " · ", Color = "t4" },
		{ Text = n .. (if n == 1 then " thread" else " threads"), Color = "t2" },
		{ Text = " · ", Color = "t4" },
		{ Text = running .. " running", Color = "run" },
		{ Text = " · ", Color = "t4" },
		{ Text = waiting .. " waiting", Color = "accent" },
		{ Text = " · ", Color = "t4" },
		{ Text = "any key", Color = "t3" },
	}
end

local function text(t: string, color: string, dim: boolean?, bold: boolean?, anim: string?)
	return UI.Text({ Text = t, Color = color :: any, Dim = dim, Bold = bold, Anim = anim :: any, Overflow = "clip" })
end

local saver = UI:Screen({
	Id = "saver",
	AnyKeyCloses = true,
	Render = function(scope: Scope, win: Window)
		-- The window as its last key said; 80 by 24 before it has.
		local size = win.Size:Get()
		local columns = math.max(1, (if size.Columns > 0 then size.Columns else 80) - CHROME_COLUMNS)
		local rows = math.max(1, (if size.Rows > 0 then size.Rows else 24) - CHROME_ROWS)
		local life = Life.new(columns, rows)
		-- a few generations first, so the first frame is already organic
		for _ = 1, 4 do
			Life.step(life)
		end
		life.gen = 0
		local gen = scope:Value(0)
		if not Theme.Reduced:Get() then
			local started = Tasks:Now()
			local timer: Timer? = nil
			local every = Tasks:Every(GENERATION_MS, function()
				if Tasks:Now() - started >= STILL_AFTER then
					if timer then
						timer:Remove()
					end
					return
				end
				if life.gen + 1 >= GENERATIONS then
					Life.seed(life)
				else
					Life.step(life)
				end
				gen:Set(gen:Get() + 1)
			end)
			timer = every
			scope:Cleanup(every)
		end
		return scope:Computed(function(use: Use)
			use(gen)
			-- Faint while it fades in after a seed and out before the next.
			local faint = math.min(life.gen + 1, GENERATIONS - life.gen) <= FADE
			local words = caption(use)
			local width = 0
			for _, span in words do
				width += utf8.len(span.Text) or 0
			end
			local mid = rows // 2
			local c0 = (columns - width) // 2
			local lines = {}
			for r, row in Life.lines(life) do
				local color = tint(r - 1, rows)
				if r - 1 >= mid - 1 and r - 1 <= mid + 1 then
					-- a cleared box around the caption
					local a, b = math.max(1, c0 - 2), math.min(columns, c0 + width + 3)
					local parts = { text(table.concat(row, "", 1, a - 1), color, faint) }
					if r - 1 == mid then
						table.insert(parts, text(string.rep(" ", c0 + 1 - a), "t4"))
						for _, span in words do
							table.insert(parts, text(span.Text, span.Color, nil, span.Bold, span.Anim))
						end
						table.insert(parts, text(string.rep(" ", b - (c0 + width)), "t4"))
					else
						table.insert(parts, text(string.rep(" ", b - a + 1), "t4"))
					end
					if b < columns then
						table.insert(parts, text(table.concat(row, "", b + 1, columns), color, faint))
					end
					table.insert(lines, UI.Row({ Children = parts }))
				else
					table.insert(lines, text(table.concat(row), color, faint))
				end
			end
			return UI.Column({ Children = lines })
		end)
	end,
})

Input:Idle({
	AfterMs = IDLE_MS,
	Run = function(inv)
		saver:Open(inv.Window)
	end,
})
