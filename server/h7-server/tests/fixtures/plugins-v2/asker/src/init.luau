local UI = h7:GetService("UI")

-- No consent is recorded for Sessions: it is left out of the grant.
local ok, err = pcall(function()
	return h7:GetService("Sessions")
end)
local said = if ok then "sessions granted" else tostring(err)

UI:Segment({
	Id = "asked",
	Bar = "status",
	Render = function(_scope, _win)
		return UI.Text({ Text = "asker: " .. said })
	end,
})
