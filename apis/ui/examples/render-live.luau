--!strict
-- A render function has no use(): it returns a scope:Computed, which re-runs
-- when the values it read with use() change.
local UI = h7:GetService("UI")

local _segment = UI:Segment({
	Id = "thread",
	Bar = "status",
	Render = function(scope: Scope, win: Window): Rendered
		return scope:Computed(function(use, _scope): Node?
			local session = use(win.Session)
			if not session then
				return nil
			end
			return UI.Text({ Text = session.Id })
		end)
	end,
})
