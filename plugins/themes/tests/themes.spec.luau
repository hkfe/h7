--!strict
-- The Token names of apis/theme/Theme.d.luau, so a palette here is checked
-- against the list, not only by Register.
local TOKENS = {
	"bg",
	"fg",
	"t0",
	"t0b",
	"t1",
	"t2",
	"t3",
	"t4",
	"hair",
	"faint",
	"cursor",
	"accent",
	"accent_dim",
	"accent_deep",
	"ok",
	"warn",
	"err",
	"err_dim",
	"user_bg",
	"user_mark",
	"user_fg",
	"assistant",
	"strong",
	"code",
	"heading",
	"code_kw",
	"code_str",
	"lnum",
	"tool_text",
	"look",
	"edit",
	"create",
	"run",
	"fail",
	"web",
	"mcp",
	"agent",
	"think",
	"think_txt",
	"plan",
	"add_fg",
	"del_fg",
	"add_bg",
	"del_bg",
	"diff_txt",
	"sel_bg",
	"meter_on",
	"meter_off",
	"agent_band",
	"agent_rail",
	"head_bg",
	"badge_bg",
	"badge_fg",
	"src_h7",
	"src_claude",
	"src_user",
	"src_project",
	"src_skill",
	"src_plugin",
	"src_script",
	"gold",
	"forge_1",
	"forge_2",
	"forge_3",
	"forge_4",
	"forge_light",
}

local function unset(palette: { [string]: string }): { string }
	local out = {}
	for _, token in TOKENS do
		if type(palette[token]) ~= "string" or not string.match(palette[token], "^#%x%x%x%x%x%x$") then
			table.insert(out, token)
		end
	end
	return out
end

describe("start", function()
	-- parity: P-THEMES-01
	it("applies ember, with every token defined, warn included", function()
		local h = H7Test.new()
		h:Start()
		expect(h.Theme.Current):toBe("ember")
		local ember = h.Theme.Palettes.ember :: any
		expect(ember):toBeTruthy()
		expect(#unset(ember)):toBe(0)
		expect(ember.warn):toBe("#f2c14e")
		expect(ember.accent):toBe("#ff8f40")
	end)

	it("defines ash, a light palette, with every token", function()
		local h = H7Test.new()
		h:Start()
		local ash = h.Theme.Palettes.ash :: any
		expect(ash):toBeTruthy()
		expect(#unset(ash)):toBe(0)
	end)
end)

describe("the palette setting", function()
	it("picks ash, and back to ember, at once", function()
		local h = H7Test.new()
		h:SetSetting("palette", "ash")
		h:Start()
		expect(h.Theme.Current):toBe("ash")

		h:SetSetting("palette", "ember")
		expect(h.Theme.Current):toBe("ember")
	end)
end)
