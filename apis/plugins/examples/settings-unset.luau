--!strict
-- Unset versus reset for an optional setting. notify_cmd is an optional
-- string with a default: unset (h7.null) saves "", which MaybeString reads as
-- nil over the default; reset removes the key, back to the default. A form
-- offers unset only for an Optional field.
local Plugins = h7:GetService("Plugins")

local form: ReadValue<SettingsForm> = Plugins:SettingsOf("working")

local function unset(key: string): Future<boolean>?
	for _, field in form:Get().Fields do
		if field.Key == key and field.Optional then
			return Plugins:SaveSettings("working", { [key] = h7.null }, form:Get().Rev)
		end
	end
	return nil
end

local function reset(key: string): Future<boolean>
	return Plugins:SaveSettings("working", {}, form:Get().Rev, { key })
end

-- In the working plugin, Settings:MaybeString("notify_cmd") then reads nil
-- after unset("notify_cmd"), though the setting has a default, and the
-- default after reset("notify_cmd").
local _ = unset
local _r = reset
