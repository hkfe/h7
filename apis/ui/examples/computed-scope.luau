--!strict
-- A Computed may leave out its scope, or take it annotated to build values
-- that live for one run.
local count: ReadValue<number> = h7.Root:Value(1)

local doubled: ReadValue<number> = h7.Root:Computed(function(use)
	return use(count) * 2
end)

local label: ReadValue<string> = h7.Root:Computed(function(use, scope: Scope)
	local suffix = scope:Value(" items")
	scope:Cleanup(function() end)
	return tostring(use(doubled)) .. use(suffix)
end)
local _text: string = label:Get()
