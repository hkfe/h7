--!strict
-- h7.null is JSON's null: in a value, an array or an object.
local _null: Json = h7.null
local _list: Json = { 1, h7.null, 2 }
local _object: Json = { name = "x", parent = h7.null }
local _maybe: Json? = nil
