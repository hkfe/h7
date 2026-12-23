local UI = h7:GetService("UI")

UI:Segment({
	Id = "grid",
	Bar = "status",
	Render = function(_scope, _win)
		return UI.Table({
			Columns = { { Key = "name", Title = "Name" }, { Key = "n", Align = "right" } },
			Rows = {
				{ Id = "a", Cells = { name = "alpha", n = UI.Text({ Text = "one" }) } },
			},
		})
	end,
})

UI:Decorate({
	Id = "mark",
	Rows = "user",
	Place = "label",
	Render = function(_scope, row, win)
		return UI.Text({
			Text = "seen " .. row.Kind .. " " .. row.Id .. " live " .. tostring(row.Live:Get())
				.. " thread " .. tostring(row.Session.Id ~= nil) .. " window " .. tostring(win.Id ~= nil),
		})
	end,
})
