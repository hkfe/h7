--!strict
-- A label on folded tool batches: "6 Task · 3 Read" (spec §16.2).
local UI = h7:GetService("UI")

UI:Decorate({
	Id = "tally",
	Rows = "batch",
	Place = "label",
	Render = function(_scope: Scope, row: ChatRow, _win: Window): Rendered
		local counts: { [string]: number } = {}
		for _, call in row.Batch or {} do
			counts[call.Verb] = (counts[call.Verb] or 0) + 1
		end
		local parts: { string } = {}
		for verb, n in counts do
			table.insert(parts, `{n} {verb}`)
		end
		return UI.Text({ Text = table.concat(parts, " · ") })
	end,
})
