--!strict
-- A label on command rows: "running" while the call runs, then its
-- result's summary ("3 lines"). Live and Result follow the row; reading
-- the result needs sessions.read.
local UI = h7:GetService("UI")

UI:Decorate({
	Id = "outcome",
	Rows = "tool",
	ToolKinds = { "run" },
	Place = "label",
	Render = function(scope: Scope, row: ChatRow, _win: Window): Rendered
		return scope:Computed(function(use, _scope): Node?
			local result = use(row.Result)
			if result then
				return UI.Text({ Text = result.Summary })
			end
			return UI.Text({ Text = if use(row.Live) then "running" else "" })
		end)
	end,
})
