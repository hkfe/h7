local UI = h7:GetService("UI")

-- Prompt is not in [services]: the plugin does not get it.
local ok, err = pcall(function()
	return h7:GetService("Prompt")
end)
local said = if ok then "prompt granted" else tostring(err)

UI:Segment({
	Id = "asked",
	Bar = "status",
	Render = function(_scope, _win)
		return UI.Text({ Text = "unprompted: " .. said })
	end,
})
