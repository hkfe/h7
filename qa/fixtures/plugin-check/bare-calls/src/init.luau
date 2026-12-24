--!strict
local Git = h7:GetService"Git"
local Input = h7:GetService "Input"
local Agents = h7:GetService("Agents")
local _Sessions = h7:GetService'Sessions'
Git:AddWorktree"/tmp"
Input:Command{ Name = "go", Run = function(inv)
	inv.Session:SetMode"bypassPermissions"
end }
Input:Command{ ["Name"] = "ghost", Run = function() end }
Agents:Start{ Cwd = "/tmp", Mode = "bypassPermissions" }
Agents:Start({ Cwd = "/tmp", ["Mode"] = "bypassPermissions" })
