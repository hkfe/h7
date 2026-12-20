--!strict
-- Save a settings form: set one key, reset another (to its default, or
-- unset when it has none). rev is the form's opaque revision.
local Plugins = h7:GetService("Plugins")

local form: SettingsForm = Plugins:SettingsOf("working"):Get()
local rev: string = form.Rev
local _saved = Plugins:SaveSettings("working", { count = true }, rev, { "words" })
local _set = Plugins:SaveSettings("working", { words = { "hm" } }, rev)
