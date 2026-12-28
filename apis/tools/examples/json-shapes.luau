--!strict
-- What type-checks as Json, as a tool output and as a Net body: literals,
-- locals with no annotation, typed arrays and maps of JSON, and values typed
-- JsonObject. A record type such as { dirty: boolean } is not one of them
-- (apis/_fail/json-typed-record*.luau).
local Net = h7:GetService("Net")

local inferred = { dirty = true, files = { "a.rs" } }
local list: { number } = { 1, 2 }
local counts: { [string]: number } = { added = 1, removed = 0 }
local status: JsonObject = { dirty = true }

local _a: Json, _b: Json, _c: Json, _d: Json = inferred, list, counts, status
local _out: ToolOutput = { Json = status }
local _inferred: ToolOutput = { Json = inferred }
local _post = Net:Post("https://example.com/status", status)
local _map = Net:Post("https://example.com/counts", counts)
