--!strict
-- expect: '(...any) -> ()'
-- A function is not JSON.
local _value: Json = function() end
