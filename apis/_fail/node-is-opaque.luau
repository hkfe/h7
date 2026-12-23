--!strict
-- expect: Expected this to be 'Node'
-- Only UI's components make a Node: a table literal is not one.
local _fake: Node = { _node = "text" }
