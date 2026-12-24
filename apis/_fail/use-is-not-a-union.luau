--!strict
-- expect: Expected this to be 'string', but got 'number'
-- use() returns the inner type: a ReadValue<number> unwraps to number, not
-- number | ReadValue<number>, so a wrong annotation is caught.
local count: ReadValue<number> = h7.Root:Value(1)
local _s = h7.Root:Computed(function(use, _scope)
	local s: string = use(count)
	return s
end)
