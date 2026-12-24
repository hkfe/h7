--!strict
-- expect: but got 'number'
-- Exports are a table.
local Plugins = h7:GetService("Plugins")
Plugins:Export(5)
