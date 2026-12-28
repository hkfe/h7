--!strict
-- Tasks:Spawn takes a function that returns a value, or nothing.
local Tasks = h7:GetService("Tasks")

local count: Future<number> = Tasks:Spawn(function()
	return 1
end)
local done: Future<nil> = Tasks:Spawn(function() end)

count:Then(function(n: number?)
	local _n = n
end)
done:Then(function() end)
