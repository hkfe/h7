--!strict
-- expect: because the former is missing fields
-- An empty palette is not a palette.
local Theme = h7:GetService("Theme")
local _h = Theme:Register("empty", {})
