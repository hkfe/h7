local UI = h7:GetService("UI")
local Input = h7:GetService("Input")

local said = h7.Root:Value("nothing")
local chosen = h7.Root:Value("one")
local text = h7.Root:Value("")

local page = UI:Screen({
	Id = "page",
	Title = "A note",
	Keys = {
		r = {
			Desc = "say so",
			Run = function(_win)
				said:Set("pressed r")
			end,
		},
	},
	Render = function(scope, _win, _props)
		return UI.Column({
			Children = {
				UI.Text({
					Text = scope:Computed(function(use)
						return "said " .. use(said)
					end),
				}),
				UI.Form({
					SubmitLabel = "Save",
					OnSubmit = function()
						said:Set("saved " .. text:Get())
					end,
					Fields = { UI.TextField({ Label = "Note", Value = text }) },
				}),
			},
		})
	end,
})

local list = UI:Float({
	Id = "list",
	Title = "Notes",
	Render = function(_scope, win, _props)
		return UI.Table({
			Columns = { { Key = "name", Title = "Name", Flex = true } },
			Rows = { { Id = "one", Cells = { name = "first" } }, { Id = "two", Cells = { name = "second" } } },
			Selected = chosen,
			OnActivate = function(id: string)
				said:Set("opened " .. id)
				page:Open(win)
			end,
		})
	end,
})

Input:Command({
	Name = "notes",
	Description = "List the notes in a float",
	Run = function(inv)
		list:Open(inv.Window)
	end,
})

Input:Command({
	Name = "note",
	Description = "Write a note on a screen",
	Run = function(inv)
		said:Set("asked " .. inv.Args)
		page:Open(inv.Window)
	end,
})
