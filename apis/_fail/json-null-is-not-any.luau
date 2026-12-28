--!strict
-- expect: '{((...any) -> ()) | JsonNull}'
-- h7.null is a JsonNull, not any, so it does not hide a function beside it.
local _list: Json = { h7.null, function() end }
