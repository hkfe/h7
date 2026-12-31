local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Usage = h7:GetService("Usage")
local History = h7:GetService("History")
local Approvals = h7:GetService("Approvals")
local Files = h7:GetService("Files")
local Settings = h7:GetService("Settings")
local Fmt = require("./fmt")

local Count = h7.Root:Value(0)
local Said = h7.Root:Value("")
local Ticks = h7.Root:Value(0)
local Changes = h7.Root:Value(0)
local greeting = Settings:String("greeting")
local loud = Settings:Bool("loud")

Settings.Changed:Connect(function()
	Changes:Set(Changes:Get() + 1)
end)

Input:Command("add", function(inv)
	Count:Set(Count:Get() + (tonumber(inv.Args) or 1))
end)

Input:Command("panel", function()
	UI:SetPanel("probe", {
		Title = "Probe",
		Elements = {
			{ Id = "count", Kind = "text", Text = tostring(Count:Get()), Tone = "ok" },
			{ Id = "add", Kind = "button", Label = "Add", Command = "add" },
		},
	})
end)

Input:Command("mount", function()
	UI:Mount({
		Id = "count",
		Slot = "sidebar",
		Title = "Count",
		Render = function()
			return UI.Stack({
				Children = {
					UI.Text({ Text = tostring(Count:Get()), Tone = "ok" }),
					UI.Button({ Text = "Add", OnPress = function()
						Count:Set(Count:Get() + 1)
					end }),
				},
			})
		end,
	})
end)

Input:Command("palette", function()
	UI:Palette("night", { Label = "Night", Colors = { accent = "#5fb3e8", ok = "#7fd1b0" } })
end)

Input:Command("words", function()
	UI:Words("busy", { Label = "Busy", Words = { "probing", "poking" } })
end)

Input:Command("usage", function(inv)
	Tasks:Spawn(function()
		local rows, e = Usage:Days(inv.Args):Await()
		Said:Set(if e then "failed: " .. tostring(e.code) else Fmt.rows(rows))
	end)
end)

Input:Command("chats", function()
	Tasks:Spawn(function()
		local _, e = History:List():Await()
		Said:Set(if e then "refused: " .. tostring(e.code) else "listed")
	end)
end)

Input:Command("stat", function(inv)
	Tasks:Spawn(function()
		local found, e = Files:Exists(inv.Args):Await()
		if e then
			Said:Set("refused: " .. tostring(e.code))
		else
			Said:Set(if found and found.Exists then "found" else "missing")
		end
	end)
end)

Input:Command("save", function(inv)
	Tasks:Spawn(function()
		local _, e = Files:Write(inv.Args, buffer.fromstring("x"), true):Await()
		Said:Set(if e then "refused: " .. tostring(e.code) else "saved")
	end)
end)

Input:Command("later", function(inv)
	Tasks:Delay(tonumber(inv.Args) or 1000, function()
		Ticks:Set(Ticks:Get() + 1)
	end)
end)

Approvals.RuleRemoved:Connect(function(e)
	Said:Set("removed " .. tostring(if type(e) == "table" then e.Id else e))
end)

h7:GetService("Plugins"):Export({
	Count = function()
		return Count:Get()
	end,
	Said = function()
		return Said:Get()
	end,
	Ticks = function()
		return Ticks:Get()
	end,
	Now = function()
		return Tasks:Now()
	end,
	Greeting = function()
		return greeting:Get()
	end,
	Loud = function()
		return loud:Get()
	end,
	Changes = function()
		return Changes:Get()
	end,
})
