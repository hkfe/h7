--!strict
-- Collection props need their items annotated (see View.d.luau's header):
-- a local typed { ListItem }, or each inline item cast with `:: ListItem`.
local UI = h7:GetService("UI")

local items: { ListItem } = {
	{ Id = "a", Content = UI.Text({ Text = "a" }) },
	{ Id = "b", Content = UI.Text({ Text = "b" }), Dim = true },
}
local _list = UI.List({ Items = items })
local _inline = UI.List({ Items = { { Id = "a", Content = UI.Text({ Text = "a" }) } :: ListItem } })

local rows: { TableRow } = { { Id = "a", Cells = { name = "main.rs" } } }
local _table = UI.Table({ Columns = { { Key = "name" } :: Column }, Rows = rows })

local nodes: { TreeNode } = { { Id = "src", Content = UI.Text({ Text = "src" }) } }
local _tree = UI.Tree({ Nodes = nodes })

local tabs: { Tab } = { { Id = "installed", Title = "Installed" }, { Id = "browse", Title = "Browse" } }
local _tabs = UI.Tabs({ Tabs = tabs, Selected = h7.Root:Value("installed"), Content = UI.Text({ Text = "" }) })

-- A live list needs no annotation: ForValues gives ReadValue<{ ListItem }>.
local names = h7.Root:Value({ "a", "b" })
local live = h7.Root:ForValues(names, function(_use: Use, _scope: Scope, name: string): ListItem
	return { Id = name, Content = UI.Text({ Text = name }) }
end)
local _live = UI.List({ Items = live })
