local UI = h7:GetService("UI")
local Seen = h7.Root:Value("")
UI:Surface({ Id = "seen", Title = "Seen", Place = "status", Render = function() return UI.Text({ Text = Seen:Get() }) end })
-- The generated Signal passes the decoded event; take its name either way.
h7:GetService("Plugins").Started:Connect(function(e)
	if type(e) == "table" then
		Seen:Set(e.Name or e.name or "")
	else
		Seen:Set(e)
	end
end)
