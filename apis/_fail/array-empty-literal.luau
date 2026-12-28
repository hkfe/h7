--!strict
-- expect: but got '{unknown}'
-- An empty literal has no element type: write h7:Array() for an empty array.
local _empty: Json = h7:Array({})
