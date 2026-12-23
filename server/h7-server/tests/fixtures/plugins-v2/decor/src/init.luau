local UI = h7:GetService("UI")
local Input = h7:GetService("Input")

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

Input:Map({
	Action = "mark",
	Keys = "f8",
	Desc = "Nothing",
	Run = function(_inv) end,
})

-- One per window: each window sees its own id.
UI:Segment({
	Id = "who",
	Bar = "status",
	Render = function(scope, win)
		local keys = Input:KeysFor("decor.mark", win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "window " .. tostring(win.Id) .. " keys " .. table.concat(use(keys), ",")
			end),
		})
	end,
})

UI:Segment({
	Id = "about",
	Bar = "status",
	Render = function(_scope, _win)
		local about = h7:About()
		return UI.Text({
			Text = table.concat({ about.Version, about.Channel, about.Os, tostring(#about.Arch > 0), tostring(#about.Home > 0) }, " "),
		})
	end,
})
