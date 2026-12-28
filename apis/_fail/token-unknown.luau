--!strict
-- expect: but got '"#ff0000"'
-- Colours are Tokens, never raw colours.
local _t: Token = "#ff0000"
