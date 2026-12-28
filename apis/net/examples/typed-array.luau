--!strict
-- A typed array is JSON as it is, and h7:Array keeps its type.
local Net = h7:GetService("Net")

local names: { string } = {}
local marked: { string } = h7:Array(names)
table.insert(marked, "a")
local counts: { number } = h7:Array({ 1, 2 })
local empty: { Json } = h7:Array()

local _f = Net:Post("https://example.com/names", marked)
local _g = Net:Post("https://example.com/counts", counts)
local _h = Net:Post("https://example.com/empty", empty)
