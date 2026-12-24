local UI = h7:GetService("UI")
local Input = h7:GetService("Input")

local said = h7.Root:Value("nothing")

-- Every member the UI table has, for the parity check with apis/ui.
local names = {}
for name in UI do
	table.insert(names, name)
end
table.sort(names)
local members = table.concat(names, ",")

UI:Segment({
	Id = "members",
	Bar = "status",
	Render = function(_scope, _win)
		return UI.Text({ Text = "members " .. members })
	end,
})

UI:Segment({
	Id = "said",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "said " .. use(said)
			end),
		})
	end,
})

-- A tool row as it runs: its call, whether it still runs, its result.
UI:Decorate({
	Id = "run",
	Rows = "tool",
	Place = "label",
	Render = function(scope, row, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				local result = use(row.Result)
				local tool = if row.Tool then row.Tool.Verb else "?"
				return "tool " .. tool .. " live " .. tostring(use(row.Live))
					.. " result " .. (if result then result.Summary else "none")
			end),
		})
	end,
})

local tab = h7.Root:Value("a")
local on = h7.Root:Value(false)
local count = h7.Root:Value(1)
local pick = h7.Root:Value("x")

local panel = UI:Split({
	Id = "panel",
	Side = "right",
	Size = 40,
	MinColumns = 100,
	Title = "Panel",
	Render = function(_scope, _win, _props)
		return UI.Tabs({
			Tabs = { { Id = "a", Title = "Form" }, { Id = "b", Title = "Tree" } },
			Selected = tab,
			Content = UI.Form({
				SubmitLabel = "Save",
				OnSubmit = function()
					said:Set("saved " .. tab:Get() .. " " .. tostring(on:Get()) .. " " .. tostring(count:Get()) .. " " .. pick:Get())
				end,
				OnCancel = function()
					said:Set("cancelled")
				end,
				Fields = {
					UI.Toggle({ Label = "On", Value = on }),
					UI.NumberField({ Label = "Count", Value = count, Min = 0 }),
					UI.Select({
						Label = "Pick",
						Value = pick,
						Options = { { Value = "x", Label = "Ex" }, { Value = "y", Label = "Why" } },
					}),
				},
			}),
		})
	end,
})

Input:Command({
	Name = "panel",
	Description = "Open a split with tabs and a form",
	Run = function(inv)
		panel:Open(inv.Window)
	end,
})

Input:Command({
	Name = "note",
	Description = "Add a row and a notice to this thread",
	Run = function(inv)
		local session = inv.Session
		if session == nil then
			said:Set("no session")
			return
		end
		UI:InsertRow(session, {
			Id = "mine",
			Render = function(_scope, win)
				return UI.Text({ Text = "row in window " .. tostring(win.Id) })
			end,
		})
		UI:Notice(session, "noted by viewer", "warn")
		said:Set("noted")
	end,
})

-- A float with a key of its own (r), toggled by the plugin's key f8: f8
-- pressed while it has the focus is not one of its Keys, so the plugin's
-- own binding runs and closes it.
local peek = UI:Float({
	Id = "peek",
	Anchor = "center",
	Title = "Peek",
	Keys = {
		r = {
			Desc = "read again",
			Run = function(_win)
				said:Set("peek r")
			end,
		},
	},
	Render = function(_scope, _win, _props)
		return UI.Text({ Text = "peeking" })
	end,
})

Input:Map({
	Action = "peek",
	Keys = "f8",
	Desc = "Open or close a float with keys of its own",
	Run = function(inv)
		peek:Toggle(inv.Window)
	end,
})

