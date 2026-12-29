--!strict
local UI = h7:GetService("UI")
local Theme = h7:GetService("Theme")

Theme:Register("mine", {
	fg = "#e0e0e0",
	accent = "#ff8800",
})

UI:Segment({
	Id = "x",
	Render = function(): Rendered
		return UI.Text({ Text = "hi", Color = "accent", Bg = "user_bg", BorderColor = "hair" })
	end,
})
