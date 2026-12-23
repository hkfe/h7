--!strict
-- expect: Expected this to be 'AnySignal'
-- Connect is a method: s.Connect(fn) passes fn as the receiver.
local v: ReadValue<number> = h7.Root:Value(1)
v.Changed.Connect(function(_x: number) end)
