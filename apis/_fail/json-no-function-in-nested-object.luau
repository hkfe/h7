--!strict
-- expect: '{ a: { b: () -> () } }'
-- Nor an object whose nested object holds one.
local function noop() end
local nested: { a: { b: () -> () } } = { a = { b = noop } }
local _value: Json = nested
