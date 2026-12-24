local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Theme = h7:GetService("Theme")

-- Every palette token (services/theme.rs TOKENS), then bg.
local TOKENS = {
	"fg", "t0", "t0b", "t1", "t2", "t3", "t4", "hair", "faint", "cursor",
	"accent", "accent_dim", "accent_deep", "ok", "warn", "err", "err_dim",
	"user_bg", "user_mark", "user_fg", "assistant", "strong", "code",
	"heading", "code_kw", "code_str", "lnum", "tool_text", "look", "edit",
	"create", "run", "fail", "web", "mcp", "agent", "think", "think_txt",
	"plan", "add_fg", "del_fg", "add_bg", "del_bg", "diff_txt", "sel_bg",
	"meter_on", "meter_off", "agent_band", "agent_rail", "head_bg",
	"badge_bg", "badge_fg", "src_h7", "src_claude", "src_user",
	"src_project", "src_skill", "src_plugin", "src_script", "gold",
	"forge_1", "forge_2", "forge_3", "forge_4", "forge_light",
}

local palette = { bg = "#0c0c0c" }
for _, token in TOKENS do
	palette[token] = "#cccccc"
end
Theme:Register("ocean", palette)
Theme:Use("ocean")
Theme:SetMotion({ Tokens = { fast = 77 } })

local said = h7.Root:Value("ms " .. tostring(Theme:Ms("fast")))

UI:Segment({
	Id = "state",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "themer: " .. use(said)
			end),
		})
	end,
})

-- With sessions:bypass, a bypass mode passes the scope check.
Input:Command({
	Name = "bypass",
	Description = "Set the thread's mode to bypassPermissions",
	Run = function(inv)
		local ok, err = pcall(function()
			inv.Session:SetMode("bypassPermissions")
		end)
		said:Set(if ok then "bypass ok" else "bypass " .. tostring(err))
	end,
})
