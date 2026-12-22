--!strict
-- expect: Expected this to be 'string', but got 'number'
-- A Computed whose callback leaves out scope still has its result type.
local count: ReadValue<number> = h7.Root:Value(1)
local doubled = h7.Root:Computed(function(use)
	return use(count) * 2
end)
local _wrong: string = doubled:Get()
