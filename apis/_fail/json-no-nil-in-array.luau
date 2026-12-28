--!strict
-- expect: '{number?}'
-- A hole is not JSON: write h7.null in an array.
local _list: Json = { 1, nil, 2 }
