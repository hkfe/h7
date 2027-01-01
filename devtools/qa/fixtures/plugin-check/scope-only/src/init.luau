--!strict
-- Sessions is never asked for: it is declared only for its scopes.
local Input = h7:GetService("Input")
local Agents = h7:GetService("Agents")
Input:Command({ Name = "go", Description = "Go", Run = function(inv)
	inv.Session:Send("hi")
end })
Agents:Start({ Cwd = "/tmp", Prompt = "p", Name = "n", Mode = "bypassPermissions" })
