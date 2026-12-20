--!strict
-- expect: '(...any) -> ()'
-- A function is not JSON, at the top or inside an array.
local _value: Json = function() end
local _list: Json = { 1, function() end }
