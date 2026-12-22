--!strict
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")

local runs = h7.Root:Value(0)

-- A winbar segment lasts no longer than the window: a lazy plugin may add it.
UI:Segment({
	Id = "ran",
	Bar = "winbar",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "later ran " .. tostring(use(runs))
			end),
		})
	end,
})

Input:Command({
	Name = "later",
	Description = "Load me",
	Run = function(_inv)
		runs:Set(runs:Get() + 1)
	end,
})
