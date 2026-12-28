--!strict
-- expect: '{ [string]: { [string]: () -> () } }'
-- Nor an object whose nested object holds one.
local function noop() end
local nested: { [string]: { [string]: () -> () } } = { a = { b = noop } }
local _value: Json = nested
