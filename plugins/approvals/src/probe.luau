--!strict
-- Which services this build of H7 hosts. H7's plugin API v2 runtime gains
-- its hosts over 0.5.0; until the ones this plugin needs are there, it
-- stays off, with one line in server.log, instead of failing to load.

local M = {}

local function unavailable(err: any): boolean
	if type(err) == "table" then
		return err.code == "h7/unavailable"
	end
	return type(err) == "string" and string.find(err, "h7/unavailable", 1, true) ~= nil
end

--- The first of `names` that `get` says H7 does not host, or nil when it
--- hosts them all. Any other error is raised.
function M.missing(get: (string) -> any, names: { string }): string?
	for _, name in names do
		local ok, err = pcall(get, name)
		if not ok then
			if unavailable(err) then
				return name
			end
			error(err, 0)
		end
	end
	return nil
end

--- Whether H7 hosts every one of `names`; when not, `off` (what stays
--- off) goes to the log.
function M.hosts(names: { string }, off: string): boolean
	local missing = M.missing(function(name: string): any
		return h7:GetService(name)
	end, names)
	if missing then
		h7:GetService("Log"):Warn(`this build of H7 does not host {missing} yet: {off}`)
		return false
	end
	return true
end

return M
