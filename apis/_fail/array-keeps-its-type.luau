--!strict
-- expect: Expected this to be '{number}', but got '{string}'
-- h7:Array keeps the element type: a { string } stays one.
local names: { string } = { "a" }
local _n: { number } = h7:Array(names)
