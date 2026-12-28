--!strict
-- motion: how plugin UI moves. On H7 0.6 a Text or Badge names a motion
-- preset (spin, pulse, sweep, twinkle) and the client runs it on its own
-- frame clock, with its own timings and its own reduced-motion choice
-- (spec 9.6). This plugin shows the presets on a listed screen, so a
-- person can see them and a plugin author can pick one, and exports
-- `Ease` for plugins that work out a frame themselves.

local UI = h7:GetService("UI")
local Plugins = h7:GetService("Plugins")
local Spec = require("./spec")

UI:Mount({
	Id = "motion",
	Slot = "screen",
	Show = "listed",
	Title = "Motion",
	Render = function(_scope: Scope)
		local rows: { Node } = {
			UI.Text({
				Text = "How plugin UI moves. Your client runs each one; with reduced motion on, it shows the still frame.",
				Tone = "dim",
			}),
		}
		for _, p in Spec.presets do
			table.insert(rows, UI.Text({ Key = p.name, Text = `{p.name}: {p.use}`, Motion = p.name }))
		end
		return UI.Stack({ Children = rows })
	end,
})

Plugins:Export({
	Ease = Spec.ease,
})
