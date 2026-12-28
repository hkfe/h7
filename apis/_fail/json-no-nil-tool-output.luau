--!strict
-- expect: '{ Json: nil }'
-- nil is not JSON: a tool's Json output must be a value (h7.null for null).
local _out: ToolOutput = { Json = nil }
