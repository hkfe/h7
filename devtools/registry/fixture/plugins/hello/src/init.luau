--!strict
-- /hello <name>: a notice that says hello. plugins.yml checks this plugin
-- when the publish gates change but no plugin does.

local Input = h7:GetService("Input")
local Notices = h7:GetService("Notices")

Input:Command("hello", function(inv)
	local name = if (inv.Args or "") == "" then "there" else inv.Args
	Notices:Raise("info", "hello/hello", "Hello " .. name, "")
end)
