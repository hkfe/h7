--!strict
-- A tool may return any JSON value: a scalar, an object or an array. Json's
-- tables are read-only in the type, so plain literals are accepted.
local Tools = h7:GetService("Tools")

local _count: Json = 42
local _list: Json = { 1, 2 }
local _status: Json = { dirty = true, files = { "a.rs", "b.rs" }, ahead = 0 }

local _handle = Tools:Register({
	Name = "status",
	Input = { type = "object" },
	Handler = function(input: any, _cx: ToolContext): ToolOutput
		if input.count then
			return { Json = 42 }
		elseif input.list then
			return { Json = { 1, 2 } }
		elseif input.empty then
			return { Json = h7:Array() }
		end
		return { Json = { dirty = true } }
	end,
})
