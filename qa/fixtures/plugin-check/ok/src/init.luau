--!strict
-- Every linted call, used as declared. "#123456" in a comment is fine.
local Settings = h7:GetService("Settings")
local Storage: Storage = h7:GetService("Storage")
local Input = h7:GetService("Input")
local Tools = h7:GetService("Tools")
local Sessions = h7:GetService("Sessions")
local Chat = h7:GetService("Chat")
local Agents = h7:GetService("Agents")
local Util = require("./util")

local flag = Settings:Bool("flag")
local count = Settings:Number("count")
local model = Settings:String("model")
local note = Settings:MaybeString("note")
local tags = Settings:List("tags")
local here = Settings:For("/tmp")
local _ = here:Bool("flag")
local _ = Settings:For("/tmp"):Bool("flag")

local titles = Storage:GetRecord("titles")
local cache = Storage:GetStore("cache")
Storage:Migrate("titles", 1, function(old: any): any
	return old
end)
Storage:Migrate("titles", 2, function(old: any): any
	return old
end)

Input:Command({ Name = "wt", Description = "Opens a worktree", Run = function(inv)
	inv.Session:Send("hi")
	Chat:Rename(inv.Session, "named")
end })
Input:Map({ Action = "threads", Keys = "ctrl+b", Desc = "Threads", Run = function() end })
Tools:Register({ Name = "status", Input = {}, Handler = function()
	return { Text = Util.say(`#{count:Get()}`) }
end })
Sessions.TurnEnded:Connect(function() end)
Agents:Start({ Cwd = "/tmp", Prompt = "p", Name = "n", Mode = "bypassPermissions" })
