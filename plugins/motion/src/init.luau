--!strict
-- motion: how H7 moves. It hands the client the timings, easings and named
-- animations (src/spec.luau) through Theme:SetMotion; the client runs them
-- on its own frame clock. sparkle's effects live here now, as the
-- `twinkle`, `sparkle_text` and `sparkle_star` presets.
--
-- The `reduced` setting turns every animation into its still frame; a
-- change applies at once. `Ease` is exported for plugins that work out a
-- frame themselves (saver).

local Theme = h7:GetService("Theme")
local Settings = h7:GetService("Settings")
local Plugins = h7:GetService("Plugins")
local Spec = require("./spec")

local reduced = Settings:Bool("reduced")

local function send()
	Theme:SetMotion({
		Tokens = Spec.tokens,
		Easings = Spec.easings,
		Presets = Spec.presets,
		Fps = Spec.fps,
		Reduced = reduced:Get(),
	})
end
h7.Root:Observer(reduced):OnBind(send)

Plugins:Export({
	Ease = Spec.ease,
})
