--!strict
-- expect: but got '{Job}'
-- Plugins:Update() with no name returns a list, not one Job.
local Plugins = h7:GetService("Plugins")
local _j: Job = Plugins:Update()
