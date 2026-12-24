--!strict
-- The motion spec: timings, easings and named animations. The client runs
-- every animation on its own frame clock; plugins name a preset
-- (`Anim = "pulse"`, `UI.Spinner({ Preset = "spinner" })`) and never send
-- frames.

local M = {}

type Preset = { [string]: any }

-- Durations, in milliseconds.
local tokens: { [string]: number } = {
	instant = 0,
	fast = 120,
	normal = 240,
	slow = 480,
	-- a spinner's frame
	step = 80,
	-- the screensaver's generations
	generation = 330,
	-- how often live views refresh
	refresh = 1000,
	-- a pulse's cycle
	pulse = 1200,
	-- the home screen's light: one crossing, then a rest
	sweep = 2200,
	rest = 3800,
}
M.tokens = tokens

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

-- Spinner frames; every glyph is one Cascadia Mono has.
local spinners: { [string]: { string } } = {
	braille = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" },
	dots = { "⠁", "⠂", "⠄", "⡀", "⢀", "⠠", "⠐", "⠈" },
	line = { "-", "\\", "|", "/" },
	twinkle = { "·", "+", "×", "*", "×", "+" },
}
M.spinners = spinners

-- Named animations, in the protocol's terms: `kind` is spin, pulse, sweep,
-- fade or tween; `ms` is one cycle, or one frame for a spin.
local t = tokens
local presets: { [string]: Preset } = {
	spinner = { kind = "spin", frames = spinners.braille, ms = t.step },
	spinner_dots = { kind = "spin", frames = spinners.dots, ms = t.step },
	spinner_line = { kind = "spin", frames = spinners.line, ms = t.step * 1.5 },
	-- a star that glints (sparkle's star, and status's `✓ N done`)
	twinkle = { kind = "spin", frames = spinners.twinkle, ms = t.fast },
	-- the working spinner's colour, breathing towards gold
	flicker = { kind = "pulse", ms = 720, to = "gold", ease = "sine" },
	pulse = { kind = "pulse", ms = t.pulse, to = "gold", ease = "sine", strength = 0.7 },
	-- the home screen's wordmark: a soft light crosses it, then rests
	ember_sweep = {
		kind = "sweep",
		ms = t.sweep,
		delay_ms = t.rest,
		ease = "sine",
		to = "forge_light",
		width = 4,
		strength = 0.9,
	},
	-- the composer's top edge while a turn runs, and fainter while only agents do
	bead = { kind = "sweep", ms = 4000, to = "accent", width = 12 },
	bead_idle = { kind = "sweep", ms = 8500, to = "accent", width = 12, strength = 0.42 },
	-- sparkle's effects (decision D3): text that glints towards gold, and a
	-- twinkling star
	sparkle_text = { kind = "pulse", ms = t.pulse, to = "gold", ease = "sine", strength = 0.7 },
	sparkle_star = { kind = "spin", frames = spinners.twinkle, ms = t.fast },
	fade_in = { kind = "fade", ms = t.normal, ease = "enter" },
	fade_out = { kind = "fade", ms = t.normal, ease = "exit", to = "bg" },
	tween = { kind = "tween", ms = t.normal, ease = "standard" },
}
M.presets = presets

M.fps = 60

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
