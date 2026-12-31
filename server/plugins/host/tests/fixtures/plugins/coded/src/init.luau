--!strict
-- Raises its own codes and matches them with h7:Is.
local Plugins = h7:GetService("Plugins")

local function push(remote: string)
	error(h7:Error("no_remote", { remote = remote }))
end

Plugins:Export({
	Push = function(remote: string): boolean
		local ok, err = pcall(push, remote)
		return not ok and h7:Is(err, "no_remote")
	end,
})
