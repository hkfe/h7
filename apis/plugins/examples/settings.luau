--!strict
-- Save a settings form: set one key and reset another (to its default, or
-- unset when it has none) in one save. rev is the form's opaque revision;
-- a save changes config.toml and so the rev, so read the form again before
-- the next save (or it fails with h7/stale_form). Futures are awaited in a
-- task, never at module load, so the saves chain with Then.
local Plugins = h7:GetService("Plugins")

local form: ReadValue<SettingsForm> = Plugins:SettingsOf("working")
local _save = Plugins:SaveSettings("working", { every_s = 4 }, form:Get().Rev, { "words" })
	:Then(function(saved: boolean?, err: H7Error?)
		if saved then
			-- The form is live: its Rev is already the new one.
			local _next = Plugins:SaveSettings("working", { extra_words = { "hm" } }, form:Get().Rev)
		elseif err then
			local _stale: boolean = err.code == "h7/stale_form"
		end
	end)
