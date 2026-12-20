--!strict
-- expect: '{ callback: () -> () }'
-- An object holding a function is not JSON. (Typed here: Luau does not check
-- an inline literal's named fields against Json, see Core.d.luau.)
local function noop() end
local hooks: { callback: () -> () } = { callback = noop }
local _value: Json = hooks
