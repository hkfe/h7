--!strict
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Git = h7:GetService("Git")

Input:Command("add", function(inv)
	Tasks:Spawn(function()
		Git:AddWorktree(inv.Args):Await()
	end)
end)
