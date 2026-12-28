--!strict
-- The screensaver: Conway's Game of Life in a cell grid, shown by the
-- client when the person has been idle a while (a screen mount with
-- Show = "idle", spec 9.6) and gone at their next key. Two generations a
-- second; every 120 it starts again from a new seed. Live cells are
-- brighter towards the middle row. Under it the caption twinkles, after
-- 0.5's sparkle star (the `twinkle` motion preset; a client set to reduced
-- motion holds it still).
--
-- Turn it off with /plugin, or `plugins.disabled = ["saver"]`.

local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Life = require("./life")

-- Cells across and down: a grid is at most 256 by 256 (spec 9.6). A
-- client draws two cells a character row when it draws pixels.
local WIDTH, HEIGHT = 120, 60
local GENERATION_MS = 500
local GENERATIONS = 120

local LEGEND = { a = "accent", b = "normal", c = "dim" }

local life = Life.new(WIDTH, HEIGHT)
-- a few generations first, so the first frame is already organic
for _ = 1, 4 do
	Life.step(life)
end
life.gen = 0
local gen = h7.Root:Value(0)

Tasks:Every(GENERATION_MS, function()
	if life.gen + 1 >= GENERATIONS then
		Life.seed(life)
	else
		Life.step(life)
	end
	gen:Set(gen:Get() + 1)
end)

UI:Mount({
	Id = "saver",
	Slot = "screen",
	Show = "idle",
	Title = "h7",
	Render = function(_scope: Scope)
		gen:Get()
		return UI.Stack({
			Children = {
				UI.Grid({ Cells = Life.grid(life), Legend = LEGEND, Pixels = true }),
				UI.Text({ Text = "h7 · any key goes back", Tone = "dim", Motion = "twinkle" }),
			},
		})
	end,
})
