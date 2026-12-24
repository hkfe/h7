--!strict
local Input = h7:GetService("Input")
Input:Command({ Name = "go", Description = "Go", Run = function() end })
Input:Command({ Name = "ghost", Description = "Not declared", Run = function() end })
Input:Map({ Action = "jump", Keys = "k", Desc = "Not declared", Run = function() end })
Input:Command({ Name = `ghost2`, Description = "Not declared", Run = function() end })
