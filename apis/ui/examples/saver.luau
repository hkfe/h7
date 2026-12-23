--!strict
-- A screen saver: after five idle minutes a screen covers the window, and
-- any key closes it without running what that key is bound to. Input:Idle
-- is lasting, so it covers windows that were open before the plugin loaded.
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")

local saver = UI:Screen({
	Id = "saver",
	AnyKeyCloses = true,
	Render = function(_scope: Scope, _win: Window, _props: any): Rendered
		return UI.Text({ Text = "idle" })
	end,
})

Input:Idle({
	AfterMs = 5 * 60 * 1000,
	Run = function(inv: Invocation)
		if not saver:IsOpen(inv.Window):Get() then
			saver:Open(inv.Window)
		end
	end,
})
