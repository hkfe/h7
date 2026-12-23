--!strict
-- expect: Expected this to be 'string', but got 'number'
-- Nor with no parameters at all.
local one = h7.Root:Computed(function()
	return 1
end)
local _wrong: string = one:Get()
