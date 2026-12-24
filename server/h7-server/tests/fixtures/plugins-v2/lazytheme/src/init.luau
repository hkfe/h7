--!strict
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Theme = h7:GetService("Theme")

-- Each lasting Theme call, as this lazy plugin loads: what it threw.
local function code(f: () -> ()): string
	local ok, err = pcall(f)
	if ok then
		return "ok"
	end
	return string.match(tostring(err), "h7/[%w_]+") or tostring(err)
end

local said = table.concat({
	"register " .. code(function()
		Theme:Register("lazy", { bg = "#000000" } :: any)
	end),
	"use " .. code(function()
		Theme:Use("lazy")
	end),
	"motion " .. code(function()
		Theme:SetMotion({ Tokens = { fast = 1 } })
	end),
}, ", ")

-- A winbar segment does not last: a lazy plugin may add it.
UI:Segment({
	Id = "said",
	Bar = "winbar",
	Render = function(_scope, _win)
		return UI.Text({ Text = "lazytheme: " .. said })
	end,
})

Input:Command({
	Name = "lazytheme",
	Description = "Load me",
	Run = function(_inv) end,
})
