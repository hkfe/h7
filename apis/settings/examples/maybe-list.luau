--!strict
-- An optional list: nil while unset (use the built-in words), {} when the
-- user set an empty list. List would return {} for both.
local Settings = h7:GetService("Settings")

local BUILT_IN = { "thinking", "pondering" }
local words: { string }? = Settings:MaybeList("words"):Get()
local _shown: { string } = words or BUILT_IN
local _folder: ReadValue<{ string }?> = Settings:For("/work/h7"):MaybeList("words")
