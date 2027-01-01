--!strict
-- A thread's log, as dispatch reads it: what its first entry says (its
-- folder, backend and model), and its entries from a position on.

local Threads = h7:GetService("Threads")
local Json = require("./json")
local Provider = require("./provider")

local M = {}

export type Created = { cwd: string, backend: string, model: string? }
export type Entry = { seq: number, kind: string, data: { [string]: any } }
--- Where reading stopped: the next read goes on after it.
export type Cursor = { seq: number, hash: buffer? }

local created: { [string]: Created } = {}

local function fieldsOf(entry: any): { [string]: any }
	local data = if entry.Json ~= "" then Json.decode(entry.Json) else nil
	return if type(data) == "table" then data else {}
end

--- What the thread's first entry says; cwd "" when it cannot be read.
function M.created(thread: string): Created
	local known = created[thread]
	if known then
		return known
	end
	local info: Created = { cwd = "", backend = "", model = nil }
	local entry, err = Threads:Transcript(thread, 0, nil, 1):Next()
	if not err and entry and entry.Kind == "thread.created" then
		local data = fieldsOf(entry)
		local c = if type(data.created) == "table" then data.created else data
		info.cwd = if type(c.cwd) == "string" then c.cwd else ""
		info.backend = if type(c.backend) == "string" then Provider.of(c.backend) else ""
		info.model = if type(c.model) == "string" and c.model ~= "" then c.model else nil
		created[thread] = info
	end
	return info
end

--- Reads the thread's entries after `from` (the start when nil), calling
--- `each` with each one; gives where it stopped, or nil and why when the
--- log could not be read.
function M.read(thread: string, from: Cursor?, each: (Entry) -> ()): (Cursor?, string?)
	local at: Cursor = from or { seq = 0, hash = nil }
	while true do
		local stream = Threads:Transcript(thread, at.seq, at.hash, 0)
		local count = 0
		while true do
			local entry, err = stream:Next()
			if err then
				return nil, err.message
			end
			if entry == nil then
				break
			end
			-- A log only moves on: an entry at or before the cursor ends it.
			if at.seq > 0 and entry.Seq <= at.seq then
				return at, nil
			end
			count += 1
			at = { seq = entry.Seq, hash = entry.Hash }
			each({ seq = entry.Seq, kind = entry.Kind, data = fieldsOf(entry) })
		end
		if count == 0 then
			return at, nil
		end
	end
end

--- Forgets a closed thread.
function M.forget(thread: string)
	created[thread] = nil
end

return M
