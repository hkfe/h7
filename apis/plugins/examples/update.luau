--!strict
-- Update one plugin (a Job) or every plugin with an update (a Job each).
local Plugins = h7:GetService("Plugins")

local one: Job = Plugins:Update("groups")
local all: { Job } = Plugins:Update()
local _first: Job? = all[1]
one.Done:Then(function(ok: boolean?)
	local _ok = ok
end)
