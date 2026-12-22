--!strict
-- themes: H7's palettes. ember (warm greys and an orange accent, for a dark
-- terminal) is the default; ash is its light twin. The `palette` setting
-- picks one, and a change applies at once.
--
-- Theme:Register refuses a palette that misses a token, so each one here
-- defines every token, `warn` included.

local Theme = h7:GetService("Theme")
local Settings = h7:GetService("Settings")

local PALETTES: { [string]: Palette } = {
	ember = require("./ember"),
	ash = require("./ash"),
}

for name, palette in PALETTES do
	Theme:Register(name, palette)
end

local chosen = Settings:String("palette")
local function apply()
	local name = chosen:Get()
	Theme:Use(if PALETTES[name] then name else "ember")
end
h7.Root:Observer(chosen):OnBind(apply)
