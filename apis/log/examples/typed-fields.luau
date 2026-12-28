--!strict
-- Log fields and SaveSettings values take a read-only JSON object, so a
-- typed map or a JsonObject is accepted, not only a literal. The settings
-- are working's own (words, extra_words, every_s), and the second save
-- waits for the first, so it sends the form's new Rev.
local Log = h7:GetService("Log")
local Plugins = h7:GetService("Plugins")

local names: { [string]: string } = { branch = "main" }
local fields: JsonObject = { dirty = true, files = 3 }
Log:Info("status", names)
Log:Warn("status", fields)

local counts: { [string]: number } = { every_s = 4 }
local words: JsonObject = { extra_words = { "hm", "uh" } }
local form: ReadValue<SettingsForm> = Plugins:SettingsOf("working")
local _save = Plugins:SaveSettings("working", counts, form:Get().Rev):Then(function(saved: boolean?, _err: H7Error?)
	if saved then
		local _again = Plugins:SaveSettings("working", words, form:Get().Rev)
	end
end)
