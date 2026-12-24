local UI = h7:GetService("UI")
local Backends = h7:GetService("Backends")

-- Without `hooks` in plugin.toml, Backends.Hook is refused.
local ok, err = pcall(function()
	return Backends.Hook
end)
local said = if ok then "hook granted" else tostring(err)

UI:Segment({
	Id = "refused",
	Bar = "status",
	Render = function(_scope, _win)
		return UI.Text({ Text = "deaf: " .. said })
	end,
})
