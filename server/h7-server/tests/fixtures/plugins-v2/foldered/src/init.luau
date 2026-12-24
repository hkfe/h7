local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Settings = h7:GetService("Settings")

local shown = h7.Root:Value("unread")
local changed = h7.Root:Value("none")
local mode = nil

-- An edit to the folder's .h7/config.toml fires Changed; the view the
-- command made reads the new value.
Settings.Changed:Connect(function(key)
	changed:Set(key)
	if mode ~= nil then
		shown:Set(mode:Get())
	end
end)

UI:Segment({
	Id = "state",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "foldered " .. use(shown) .. " | changed " .. use(changed)
			end),
		})
	end,
})

Input:Command({
	Name = "foldered",
	Description = "Show the mode as the thread's folder sees it",
	Run = function(inv)
		if inv.Session == nil then
			shown:Set("no session")
			return
		end
		mode = Settings:For(inv.Session):String("mode")
		shown:Set(mode:Get())
	end,
})
