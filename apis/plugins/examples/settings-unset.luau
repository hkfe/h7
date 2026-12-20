--!strict
-- Unset versus reset for an optional setting. discord's client_id is an
-- optional string: unset (h7.null) saves "", which MaybeString reads as nil;
-- reset removes the key, back to its default. Over a non-empty default the
-- two differ: unset reads nil, reset reads the default. A form offers unset
-- only for an Optional field.
local Plugins = h7:GetService("Plugins")

local form: ReadValue<SettingsForm> = Plugins:SettingsOf("discord")

local function unset(key: string): Future<boolean>?
	for _, field in form:Get().Fields do
		if field.Key == key and field.Optional then
			return Plugins:SaveSettings("discord", { [key] = h7.null }, form:Get().Rev)
		end
	end
	return nil
end

local function reset(key: string): Future<boolean>
	return Plugins:SaveSettings("discord", {}, form:Get().Rev, { key })
end

-- In the discord plugin, Settings:MaybeString("client_id") then reads nil
-- after unset("client_id"), and its default ("", so nil too) after
-- reset("client_id").
local _ = unset
local _r = reset
