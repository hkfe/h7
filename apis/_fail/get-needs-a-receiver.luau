--!strict
-- expect: Argument count mismatch
-- Get is a method: v.Get() without a receiver is an error.
local v: ReadValue<number> = h7.Root:Value(1)
local _n: number = v.Get()
