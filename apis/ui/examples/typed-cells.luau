--!strict
-- A row's cells may come from a typed map of text or of nodes.
local UI = h7:GetService("UI")

local texts: { [string]: string } = { branch = "main", path = "C:/src/app" }
local nodes: { [string]: Node } = { branch = UI.Text({ Text = "main" }) }
local _rows: { TableRow } = {
	{ Id = "a", Cells = texts },
	{ Id = "b", Cells = nodes },
	{ Id = "c", Cells = { branch = "main", path = UI.Text({ Text = "C:/src/app" }) } },
}
