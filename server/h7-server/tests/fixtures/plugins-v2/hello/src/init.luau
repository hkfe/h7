--!strict
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Log = h7:GetService("Log")
local Tasks = h7:GetService("Tasks")
local Words = require("./words")

local count = h7.Root:Value(0)

UI:Segment({
	Id = "count",
	Bar = "status",
	Order = 10,
	Render = function(scope, _win)
		return UI.Row({
			Gap = 1,
			Children = {
				UI.Text({ Text = Words.label, Color = "t2" }),
				UI.Text({
					Text = scope:Computed(function(use)
						return "hellos " .. tostring(use(count))
					end),
				}),
			},
		})
	end,
})

Input:Command({
	Name = "hello",
	Description = "Count hellos: /hello [n]",
	Run = function(inv)
		local n = tonumber(inv.Args) or 1
		if n > 100 then
			Log:Problem("too_many", { n = n })
			return
		end
		count:Set(count:Get() + n)
	end,
})

Input:Command({
	Name = "soon",
	Description = "Count one hello in a moment",
	Run = function(_inv)
		Tasks:Delay(10, function()
			count:Set(count:Get() + 1)
		end)
	end,
})

Input:Command({
	Name = "boom",
	Description = "Throws",
	Run = function(_inv)
		error("boom went the plugin")
	end,
})

Input:Map({
	Action = "bump",
	Keys = "f7",
	Desc = "Count one hello",
	Run = function(_inv)
		count:Set(count:Get() + 1)
	end,
})
