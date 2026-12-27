local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Greeted = h7.Root:Value("hello")
-- The surface still renders; the host drops the view (no View node).
UI:Surface({ Id = "hi", Title = "Hi", Place = "status", Render = function() return UI.Text({ Text = Greeted:Get() }) end })
Input:Command("greet", function(inv) Greeted:Set(inv.Args) end)
-- Tests read the state through plugin.invoke.
h7:GetService("Plugins"):Export({ State = function() return Greeted:Get() end })
