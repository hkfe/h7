--!strict
-- expect: '{ dirty: boolean }'
-- A value typed as a record with named fields is not Json: type it
-- JsonObject (apis/tools/examples/json-shapes.luau).
local status: { dirty: boolean } = { dirty = true }
local _value: Json = status
