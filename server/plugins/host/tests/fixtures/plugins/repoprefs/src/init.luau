-- Reads its settings as a folder or a thread sees them; the tests read
-- them back through plugin.invoke.
local Settings = h7:GetService("Settings")
local changed = h7.Root:Value("")
Settings.Changed:Connect(function(key, layer, thread)
	local where = if thread then "@" .. thread else ""
	changed:Set(changed:Get() .. key .. "@" .. layer .. where .. ";")
end)
local function read(view)
	return {
		model = view:String("model"):Get(),
		count = view:Number("count"):Get(),
		allow_all = view:Bool("allow_all"):Get(),
		changed = changed:Get(),
	}
end
h7:GetService("Plugins"):Export({
	Folder = function(dir)
		return read(Settings:For(dir))
	end,
	Thread = function(thread)
		local seen = read(Settings:For(thread))
		seen.get = Settings:Get("model", thread):Get()
		return seen
	end,
})
