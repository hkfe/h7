-- Reads its settings; the tests read them back through plugin.invoke.
local Settings = h7:GetService("Settings")
local greeting = Settings:String("greeting")
local count = Settings:Number("count")
local loud = Settings:Bool("loud")
local changed = h7.Root:Value("")
Settings.Changed:Connect(function(key)
	changed:Set(changed:Get() .. key .. ";")
end)
h7:GetService("Plugins"):Export({
	State = function()
		return { greeting = greeting:Get(), count = count:Get(), loud = loud:Get(), changed = changed:Get() }
	end,
})
