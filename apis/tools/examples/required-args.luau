--!strict
-- A tool with a required argument. plugin.toml declares its schema, so the
-- agent sees it before the plugin loads:
--
--   [tools.read_note]
--   description = "A note by name"
--   read_only = true
--   input = { type = "object", properties = { name = { type = "string" } }, required = ["name"] }
--
-- Register may leave Input out (the manifest's is used); here it gives the
-- same schema, which it must.
local Tools = h7:GetService("Tools")

local _handle = Tools:Register({
	Name = "read_note",
	Input = { type = "object", properties = { name = { type = "string" } }, required = { "name" } },
	Handler = function(input: any, _cx: ToolContext): ToolOutput
		local name = input.name
		if type(name) ~= "string" then
			return { Error = "name is required" }
		end
		return { Text = "note " .. name }
	end,
})
