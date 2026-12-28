--!strict
-- A palette gives every Token. Register's Palette type refuses a table with
-- one missing; an unknown key fails at run time with h7/theme_incomplete.
local Theme = h7:GetService("Theme")

local night: Palette = {
	bg = "#000000", fg = "#ffffff", t0 = "#000000", t0b = "#000000", t1 = "#000000", t2 = "#000000", t3 = "#000000", t4 = "#000000",
	hair = "#000000", faint = "#000000", cursor = "#000000",
	accent = "#000000", accent_dim = "#000000", accent_deep = "#000000",
	ok = "#000000", warn = "#000000", err = "#000000", err_dim = "#000000",
	user_bg = "#000000", user_mark = "#000000", user_fg = "#000000", assistant = "#000000", strong = "#000000", code = "#000000", heading = "#000000",
	code_kw = "#000000", code_str = "#000000", lnum = "#000000", tool_text = "#000000",
	look = "#000000", edit = "#000000", create = "#000000", run = "#000000", fail = "#000000", web = "#000000", mcp = "#000000", agent = "#000000", think = "#000000", think_txt = "#000000", plan = "#000000",
	add_fg = "#000000", del_fg = "#000000", add_bg = "#000000", del_bg = "#000000", diff_txt = "#000000", sel_bg = "#000000",
	meter_on = "#000000", meter_off = "#000000",
	agent_band = "#000000", agent_rail = "#000000", head_bg = "#000000", badge_bg = "#000000", badge_fg = "#000000",
	src_h7 = "#000000", src_claude = "#000000", src_user = "#000000", src_project = "#000000", src_skill = "#000000", src_plugin = "#000000", src_script = "#000000",
	gold = "#000000", forge_1 = "#000000", forge_2 = "#000000", forge_3 = "#000000", forge_4 = "#000000", forge_light = "#000000",
}

local _handle = Theme:Register("night", night)
