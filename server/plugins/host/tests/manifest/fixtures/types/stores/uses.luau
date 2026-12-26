--!strict
-- Uses the generated types, so a type the definition files do not export
-- is an error (CI, luau job). The values check each field's type.
local run: Store_runs = {
	id = "a",
	tags = { "x", "y" },
	took_ms = nil,
	meta = { by = "me", retries = { 1, 2 }, extra = true },
}
local seen: Store_seen = true
local values: SettingValues = { limit = 10 }
-- An optional int setting still reads as a number, never nil.
local limit: number = values.limit
return { run, seen, limit }
