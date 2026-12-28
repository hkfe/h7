local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
Input:Command("sync", function() end)
Input:Command("hide", function() UI:RemovePanel("status") end)
UI:SetPanel("status", { Title = "Sync", Elements = {
	{ Id = "state", Kind = "text", Text = "up to date", Tone = "ok" },
	{ Id = "now", Kind = "button", Label = "Sync now", Command = "sync" },
} })
