-- Reads its settings as a folder sees them; the tests read them back
-- through plugin.invoke.
local Settings = h7:GetService("Settings")
local changed = h7.Root:Value("")
Settings.Changed:Connect(function(key, layer)
	changed:Set(changed:Get() .. key .. "@" .. layer .. ";")
end)
h7:GetService("Plugins"):Export({
	Folder = function(dir)
		local view = Settings:For(dir)
		return {
			model = view:String("model"):Get(),
			count = view:Number("count"):Get(),
			allow_all = view:Bool("allow_all"):Get(),
			changed = changed:Get(),
		}
	end,
})
