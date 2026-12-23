--!strict
-- expect: 'Future<nil>'
-- A callback that returns nothing gives a Future<nil>, not any.
local Tasks = h7:GetService("Tasks")
local _f: Future<number> = Tasks:Spawn(function() end)
