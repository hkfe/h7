--!strict
-- ash: ember for a light terminal. The same roles and the same warm
-- family, darkened so text reads on a pale background.

local ash: Palette = {
	bg = "#f4f2ee", fg = "#2a2622",
	-- text, brightest to faintest: on a light ground the strongest is darkest
	t0 = "#1c1916", t0b = "#120f0c", t1 = "#2a2622", t2 = "#5c554e", t3 = "#8a827a", t4 = "#bdb5ad",
	hair = "#d9d3cc", faint = "#e6e1db", cursor = "#2a2622",
	accent = "#c8561a", accent_dim = "#d98a5c", accent_deep = "#f0d2bf",
	ok = "#3f7d2a", warn = "#9a6a00", err = "#b8392a", err_dim = "#d0877d",
	-- your message
	user_bg = "#f6e3d3", user_mark = "#c8561a", user_fg = "#1c1916",
	-- the model's text
	assistant = "#3a3430", strong = "#120f0c", code = "#a34a12", heading = "#b54f14",
	code_kw = "#c8561a", code_str = "#6b6a1f", lnum = "#a69d94",
	-- what tools do
	tool_text = "#4f4842",
	look = "#8a6418", edit = "#c8561a", create = "#a65f12", run = "#3f7d2a", fail = "#b8392a",
	web = "#2b7466", mcp = "#8a4a84", agent = "#a2562a",
	think = "#7a6d62", think_txt = "#857a72", plan = "#c8561a",
	-- diffs and selection
	add_fg = "#3f7d2a", del_fg = "#b8392a", add_bg = "#e3f0da", del_bg = "#f6dcd8", diff_txt = "#2a2622",
	sel_bg = "#f0d9c6",
	meter_on = "#c8561a", meter_off = "#ddd6cf",
	-- subagents and badges
	agent_band = "#f1e8df", agent_rail = "#d6b89e", head_bg = "#efd3bd",
	badge_bg = "#c8561a", badge_fg = "#fff8f2",
	-- where `/` menu entries come from
	src_h7 = "#c8561a", src_claude = "#8a6418", src_user = "#a65f12", src_project = "#3f7d2a",
	src_skill = "#8a4a84", src_plugin = "#2b7466", src_script = "#a2562a",
	-- the spinner's flicker and the wordmark
	gold = "#b07a10",
	forge_1 = "#b07a10", forge_2 = "#c96a1c", forge_3 = "#c8561a", forge_4 = "#9e3f12",
	forge_light = "#fffaf0",
}

return ash
