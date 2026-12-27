local Seen = h7.Root:Value("")
-- The generated Signal passes the decoded event; take its name either way.
h7:GetService("Plugins").Started:Connect(function(e)
	if type(e) == "table" then
		Seen:Set(e.Name or e.name or "")
	else
		Seen:Set(e)
	end
end)
h7:GetService("Plugins"):Export({ State = function() return Seen:Get() end })
