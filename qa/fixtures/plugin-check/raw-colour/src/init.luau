--!strict
local UI = h7:GetService("UI")
local Theme = h7:GetService("Theme")
local RED = "#ff0000"
Theme:Register("mine", { err = "#cc0000" })
UI:Segment({
	Id = "x",
	Render = function(): Rendered
		return UI.Text({ Text = "#notacolour", Color = "red", Bg = "#00ff00", Track = "meter_off" })
	end,
})
local _ = RED
local _ = `#0000ff`
