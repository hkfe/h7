--!strict
-- The background token, as the approval card's contrast check uses it.
local UI = h7:GetService("UI")

local bg: Token = "bg"
local _card = UI.Text({ Text = "Allow?", Color = "fg", Bg = bg })
local source: Token = "src_plugin"
local _from = UI.Text({ Text = "plugin", Color = source })
