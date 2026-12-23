local UI = h7:GetService("UI")
local Approvals = h7:GetService("Approvals")

UI:Segment({
	Id = "seen",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				local out = {}
				for _, p in ipairs(use(Approvals.Pending)) do
					table.insert(out, p.Id .. "=" .. tostring(p.Seen))
				end
				return "waiting [" .. table.concat(out, " ") .. "]"
			end),
		})
	end,
})
