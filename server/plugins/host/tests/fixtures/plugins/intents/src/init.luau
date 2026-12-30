local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Said = h7.Root:Value("waiting")
-- Asks the window that ran it; its state says how the ask ended.
Input:Command("ask", function(inv)
	local a = inv:Ask({ Form = "confirm", Question = "Sure?", TimeoutMs = 1000 })
	Said:Set(a.Outcome .. " " .. tostring(a.Value))
end)
-- Returns nothing while a task works on.
Input:Command("work", function()
	Tasks:Spawn(function() Tasks:Sleep(1e9):Await() end)
end)
-- Never returns.
Input:Command("stuck", function()
	Tasks:Sleep(1e9):Await()
end)
h7:GetService("Plugins"):Export({ State = function() return Said:Get() end })
