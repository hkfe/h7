local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local N = h7.Root:Value(0)
UI:Surface({ Id = "n", Title = "N", Place = "status", Render = function() return UI.Text({ Text = tostring(N:Get()) }) end })
-- Tasks counts in milliseconds; 250 ms is the shortest period it runs.
h7:GetService("Tasks"):Every(10, function() N:Set(N:Get() + 1) end)
Input:Command("spin", function() while true do end end)
