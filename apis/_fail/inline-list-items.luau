--!strict
-- expect: '{{ Content: Node, Id: string }}'
-- Known gap: an inline item literal is not typed through CanBeState's union
-- (View.d.luau's header). When this starts passing, drop the annotation
-- advice there and in ui/examples/collections.luau.
local UI = h7:GetService("UI")
local _list = UI.List({ Items = { { Id = "a", Content = UI.Text({ Text = "a" }) } } })
