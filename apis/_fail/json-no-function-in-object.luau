--!strict
-- expect: '{ [string]: () -> () }'
-- An object holding a function is not JSON. (Typed as a map here: Luau does
-- not check a literal's named fields against Json, see Core.d.luau.)
local function noop() end
local hooks: { [string]: () -> () } = { callback = noop }
local _value: Json = hooks
