-- Stands in for the ported motion: v1 plugins that `h7.require("motion")`
-- get h7-server's bridge instead of this.
local UI = h7:GetService("UI")

UI:Segment({
	Id = "here",
	Bar = "status",
	Render = function(_scope, _win)
		return UI.Text({ Text = "v2 motion" })
	end,
})
