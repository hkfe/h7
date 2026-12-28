--!strict
-- expect: '{((...any) -> ()) | number}'
-- A function is not JSON inside an array either.
local _list: Json = { 1, function() end }
