-- One of each handle a plugin holds: a mount, a command, a key, a timer,
-- a subscription, exports and a hook. The reload tests count them in the
-- host.
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Plugins = h7:GetService("Plugins")
local Hooks = h7:GetService("Hooks")
local Count = h7.Root:Value(0)
local function bump()
	Count:Set(Count:Get() + 1)
end
UI:Mount({ Id = "count", Slot = "status", Title = "Count", Render = function()
	return UI.Text({ Text = tostring(Count:Get()) })
end })
Input:Command("bump", bump)
Input:Key("bump", bump)
Tasks:Every(60000, bump)
Plugins.Started:Connect(function() end)
Plugins:Export({ State = function() return tostring(Count:Get()) end })
Hooks:On("tool.check", function()
	return "pass"
end)
