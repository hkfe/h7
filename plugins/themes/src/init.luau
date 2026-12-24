--!strict
-- themes: H7's palettes. ember (warm greys and an orange accent, for a dark
-- terminal) is the default; ash is its light twin. The `palette` setting
-- picks one, and a change applies at once.
--
-- Theme:Register refuses a palette that misses a token, so each one here
-- defines every token, `warn` included.

local Theme = h7:GetService("Theme")
local Settings = h7:GetService("Settings")

-- The palettes are written inside Theme:Register: raw colours belong
-- nowhere else (h7 plugin check, h7/raw_colour).

-- ember: warm greys, an orange accent, a faint warm band behind your
-- messages. For a dark terminal: the TUI never paints the window's
-- background, so `bg` is only what colours fade towards.
Theme:Register("ember", {
	bg = "#0c0c0c",
	fg = "#cccccc",
	-- text, brightest to faintest
	t0 = "#ececec",
	t0b = "#f2f2f2",
	t1 = "#cccccc",
	t2 = "#8c8c8c",
	t3 = "#5f5f5f",
	t4 = "#363636",
	hair = "#262626",
	faint = "#1f1f1f",
	cursor = "#d0d0d0",
	accent = "#ff8f40",
	accent_dim = "#a8602e",
	accent_deep = "#5a3018",
	ok = "#a3cf8a",
	warn = "#f2c14e",
	err = "#ef7a68",
	err_dim = "#b0645a",
	-- your message: a faint warm band, an ember marker, bright bold text
	user_bg = "#2a1d13",
	user_mark = "#ff8f40",
	user_fg = "#fff4ea",
	-- the model's text
	assistant = "#d2ccc6",
	strong = "#f6f2ee",
	code = "#ffb27a",
	heading = "#ff9a52",
	code_kw = "#ff8f40",
	code_str = "#c9c48a",
	lnum = "#4a4440",
	-- what tools do; their lines' text, a step dimmer than the model's
	tool_text = "#a8a29c",
	look = "#e2bf8a",
	edit = "#ff8f40",
	create = "#ffc48a",
	run = "#a3cf8a",
	fail = "#ef7a68",
	web = "#8fc1b6",
	mcp = "#d6a7d0",
	agent = "#e7a87c",
	think = "#9d8f84",
	think_txt = "#857a72",
	plan = "#ff8f40",
	-- diffs and selection
	add_fg = "#a3cf8a",
	del_fg = "#ef7a68",
	add_bg = "#15200f",
	del_bg = "#2a1512",
	diff_txt = "#d6d0ca",
	sel_bg = "#2e2016",
	meter_on = "#ff8f40",
	meter_off = "#2e2a27",
	-- subagents and badges
	agent_band = "#1b1511",
	agent_rail = "#4a3526",
	head_bg = "#3a2214",
	badge_bg = "#ff8f40",
	badge_fg = "#1a0e06",
	-- where `/` menu entries come from
	src_h7 = "#ff8f40",
	src_claude = "#e2bf8a",
	src_user = "#ffc48a",
	src_project = "#a3cf8a",
	src_skill = "#d6a7d0",
	src_plugin = "#8fc1b6",
	src_script = "#e7a87c",
	-- the spinner's flicker, and the home screen's wordmark: top to bottom, and its light
	gold = "#ffd08a",
	forge_1 = "#ffd08a",
	forge_2 = "#ffa552",
	forge_3 = "#f47d30",
	forge_4 = "#c9561d",
	forge_light = "#fff3dc",
})

-- ash: ember for a light terminal. The same roles and the same warm
-- family, darkened so text reads on a pale background.
Theme:Register("ash", {
	bg = "#f4f2ee",
	fg = "#2a2622",
	-- text, brightest to faintest: on a light ground the strongest is darkest
	t0 = "#1c1916",
	t0b = "#120f0c",
	t1 = "#2a2622",
	t2 = "#5c554e",
	t3 = "#8a827a",
	t4 = "#bdb5ad",
	hair = "#d9d3cc",
	faint = "#e6e1db",
	cursor = "#2a2622",
	accent = "#c8561a",
	accent_dim = "#d98a5c",
	accent_deep = "#f0d2bf",
	ok = "#3f7d2a",
	warn = "#9a6a00",
	err = "#b8392a",
	err_dim = "#d0877d",
	-- your message
	user_bg = "#f6e3d3",
	user_mark = "#c8561a",
	user_fg = "#1c1916",
	-- the model's text
	assistant = "#3a3430",
	strong = "#120f0c",
	code = "#a34a12",
	heading = "#b54f14",
	code_kw = "#c8561a",
	code_str = "#6b6a1f",
	lnum = "#a69d94",
	-- what tools do
	tool_text = "#4f4842",
	look = "#8a6418",
	edit = "#c8561a",
	create = "#a65f12",
	run = "#3f7d2a",
	fail = "#b8392a",
	web = "#2b7466",
	mcp = "#8a4a84",
	agent = "#a2562a",
	think = "#7a6d62",
	think_txt = "#857a72",
	plan = "#c8561a",
	-- diffs and selection
	add_fg = "#3f7d2a",
	del_fg = "#b8392a",
	add_bg = "#e3f0da",
	del_bg = "#f6dcd8",
	diff_txt = "#2a2622",
	sel_bg = "#f0d9c6",
	meter_on = "#c8561a",
	meter_off = "#ddd6cf",
	-- subagents and badges
	agent_band = "#f1e8df",
	agent_rail = "#d6b89e",
	head_bg = "#efd3bd",
	badge_bg = "#c8561a",
	badge_fg = "#fff8f2",
	-- where `/` menu entries come from
	src_h7 = "#c8561a",
	src_claude = "#8a6418",
	src_user = "#a65f12",
	src_project = "#3f7d2a",
	src_skill = "#8a4a84",
	src_plugin = "#2b7466",
	src_script = "#a2562a",
	-- the spinner's flicker and the wordmark
	gold = "#b07a10",
	forge_1 = "#b07a10",
	forge_2 = "#c96a1c",
	forge_3 = "#c8561a",
	forge_4 = "#9e3f12",
	forge_light = "#fffaf0",
})

local NAMES = { ember = true, ash = true }

local chosen = Settings:String("palette")
local function apply()
	local name = chosen:Get()
	Theme:Use(if NAMES[name] then name else "ember")
end
h7.Root:Observer(chosen):OnBind(apply)
