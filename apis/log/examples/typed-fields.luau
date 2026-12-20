--!strict
-- Log fields and SaveSettings values take a read-only JSON object, so a
-- typed map or a JsonObject is accepted, not only a literal.
local Log = h7:GetService("Log")
local Plugins = h7:GetService("Plugins")

local names: { [string]: string } = { branch = "main" }
local fields: JsonObject = { dirty = true, files = 3 }
Log:Info("status", names)
Log:Warn("status", fields)

local counts: { [string]: number } = { every_s = 4 }
local form: ReadValue<SettingsForm> = Plugins:SettingsOf("working")
local _save = Plugins:SaveSettings("working", counts, form:Get().Rev)
local _again = Plugins:SaveSettings("working", fields, form:Get().Rev)
