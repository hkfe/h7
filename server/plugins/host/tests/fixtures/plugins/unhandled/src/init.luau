local Input = h7:GetService("Input")
Input:Command("both", function() return "ok" end)
-- Neither is in plugin.toml, so nothing can run them.
Input:Command("extra", function() end)
Input:Key("stray", function() end)
