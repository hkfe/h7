--!strict
local Input = h7:GetService("Input")
local Settings = h7:GetService("Settings")

local flag = Settings:Bool("flag")

Input:Command({ Name = "wt", Description = "Opens a worktree", Run = function() end })
Input:Map({ Action = "threads", Keys = "ctrl+b", Desc = "Shows the threads", Run = function()
	local _ = flag:Get()
end })
