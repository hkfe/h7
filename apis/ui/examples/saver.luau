--!strict
-- A screen saver: after five idle minutes a screen covers the window, and
-- any key closes it without running what that key is bound to.
local UI = h7:GetService("UI")
local Windows = h7:GetService("Windows")

local saver = UI:Screen({
	Id = "saver",
	AnyKeyCloses = true,
	Render = function(_scope: Scope, _win: Window, _props: any): Rendered
		return UI.Text({ Text = "idle" })
	end,
})

Windows.Opened:Connect(function(win: Window)
	win.IdleMs.Changed:Connect(function(ms: number)
		if ms >= 5 * 60 * 1000 and not saver:IsOpen(win):Get() then
			saver:Open(win)
		end
	end)
end)
