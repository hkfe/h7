--!strict
-- Raises its own codes and matches them with h7:Is.
local Plugins = h7:GetService("Plugins")

local function push(remote: string)
	error(h7:Error("no_remote", { remote = remote }))
end

local function pushAll(remote: string)
	error(h7:Error("push_failed", { remote = remote }))
end

Plugins:Export({
	Push = function(remote: string): boolean
		local ok, err = pcall(push, remote)
		return not ok and h7:Is(err, "no_remote")
	end,
	PushAll = function(remote: string): boolean
		local ok, err = pcall(pushAll, remote)
		return not ok and h7:Is(err, "push_failed")
	end,
})
