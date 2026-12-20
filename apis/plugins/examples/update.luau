--!strict
-- Update one plugin (a Job) or every plugin with an update (a Job each).
local Plugins = h7:GetService("Plugins")

local one: Job = Plugins:Update("groups")
local all: { Job } = Plugins:Update()
local _first: Job? = all[1]
one.Done:Then(function(ok: boolean?)
	local _ok = ok
end)

-- An update whose permissions changed waits at "confirming" for core's
-- prompt; esc there ends it "declined", and Done resolves false.
one.Step.Changed:Connect(function(step)
	if step == "confirming" or step == "declined" then
		local _err: string? = one.Error:Get()
	end
end)
