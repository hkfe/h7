local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Serving = h7.Root:Value("idle")
UI:Surface({ Id = "serving", Title = "Serving", Place = "status", Render = function() return UI.Text({ Text = Serving:Get() }) end })
-- Hold never answers in time: the caller waits until hang stops.
h7:GetService("Plugins"):Export({ Hold = function()
	Serving:Set("serving")
	Tasks:Sleep(600000):Await()
	return "late"
end })
