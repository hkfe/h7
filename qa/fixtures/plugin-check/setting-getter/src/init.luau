--!strict
local Settings = h7:GetService("Settings")
local _ = Settings:Number("flag")
local _ = Settings:String("token")
local _ = Settings:MaybeString("mode")
local _ = Settings:Bool("nope")
local view = Settings:For("/tmp")
local _ = view:Number("flag")
local _ = Settings:Bool("flag")
