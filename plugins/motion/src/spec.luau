--!strict
-- The motion presets plugin UI can name (spec 9.6), and the easing curves
-- for code that works out a frame itself. The client owns the timings:
-- nothing here is sent to it.

local M = {}

export type Preset = { name: Motion, use: string }

-- In the order the screen shows them.
local presets: { Preset } = {
	{ name = "spin", use = "a turning spinner before the words, for work in progress" },
	{ name = "twinkle", use = "a glinting star before the words" },
	{ name = "pulse", use = "the words' colour breathes towards the accent" },
	{ name = "sweep", use = "a soft light crosses the words" },
}
M.presets = presets

-- Easing curves: cubic Bezier control points { x1, y1, x2, y2 }, as in CSS.
local easings: { [string]: { number } } = {
	linear = { 0, 0, 1, 1 },
	-- most movement: quick to start, gentle to settle
	standard = { 0.4, 0, 0.2, 1 },
	-- things arriving
	enter = { 0, 0, 0.2, 1 },
	-- things leaving
	exit = { 0.4, 0, 1, 1 },
	-- loops that breathe
	sine = { 0.37, 0, 0.63, 1 },
}
M.easings = easings

-- An easing's value at `x` (0 to 1), for code that works out a frame itself.
function M.ease(name: string, x: number): number
	local c = easings[name] or easings.standard
	local x1, y1, x2, y2 = c[1], c[2], c[3], c[4]
	if x <= 0 or x >= 1 or (x1 == y1 and x2 == y2) then
		return math.clamp(x, 0, 1)
	end
	local function at(a: number, b: number, s: number): number
		return 3 * a * s * (1 - s) ^ 2 + 3 * b * s * s * (1 - s) + s ^ 3
	end
	-- find s where the curve's x is `x`, by bisection
	local lo, hi = 0, 1
	for _ = 1, 24 do
		local mid = (lo + hi) / 2
		if at(x1, x2, mid) < x then
			lo = mid
		else
			hi = mid
		end
	end
	return at(y1, y2, (lo + hi) / 2)
end

return M
