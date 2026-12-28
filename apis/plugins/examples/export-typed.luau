--!strict
-- A provider declares its Exports type (src/exports.luau) and exports a
-- value annotated with it.
local Plugins = h7:GetService("Plugins")

export type Exports = {
	Groups: ReadValue<{ [string]: string }>,
	Rename: (id: string, name: string) -> boolean,
}

local groups = h7.Root:Value({} :: { [string]: string })
local api: Exports = {
	Groups = groups,
	Rename = function(id: string, name: string): boolean
		groups:Set(table.clone(groups:Get()))
		return id ~= "" and name ~= ""
	end,
}
Plugins:Export(api)
