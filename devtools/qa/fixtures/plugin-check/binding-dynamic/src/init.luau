--!strict
local Input = h7:GetService("Input")
for _, name in { "a", "b" } do
	Input:Command({ Name = name, Description = name, Run = function() end })
end
