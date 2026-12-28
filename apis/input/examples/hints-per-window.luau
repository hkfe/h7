--!strict
-- A key hint per window: a repo's .h7 may unbind the key in its folder, so
-- two windows on different folders can show different keys. KeysFor with
-- the window applies that folder's unbinds; without it, neither window's.
local Input = h7:GetService("Input")
local Windows = h7:GetService("Windows")

local function hints(): { [number]: { string } }
	local out: { [number]: { string } } = {}
	for _, win in Windows.All:Get() do
		out[win.Id] = Input:KeysFor("git.status", win):Get()
	end
	return out
end

local _everywhere: { string } = Input:KeysFor("git.status"):Get()
local _hints = hints
local first = Windows.All:Get()[1]
if first then
	local _seen: { Binding } = Input:BindingsIn(first):Get()
end
