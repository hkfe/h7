--!strict
-- Live values narrower than a prop's type are accepted: a ReadValue<Node>
-- where Rendered (CanBeState<Node?>) is expected, a ReadValue<number> where
-- Width (CanBeState<Length>) is.
local UI = h7:GetService("UI")

local width: ReadValue<number> = h7.Root:Value(10)
local label = UI.Text({ Text = "hi", Width = width })

local _segment = UI:Segment({
	Id = "clock",
	Bar = "status",
	Render = function(scope: Scope, _win: Window): Rendered
		local node: ReadValue<Node> = scope:Computed(function(_use, _scope)
			return label
		end)
		return node
	end,
})
