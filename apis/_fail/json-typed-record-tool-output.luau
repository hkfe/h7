--!strict
-- expect: '{ Json: { dirty: boolean } }'
-- The same for a tool's Json output.
local status: { dirty: boolean } = { dirty = true }
local _out: ToolOutput = { Json = status }
