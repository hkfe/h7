--!strict
-- The pure parts of plugin reports (plugin API v3 17.6): the JSON body
-- /api/plugin-reports takes, from the batch Plugins:Reports gives. No H7
-- calls here, so specs test it directly.
--
-- H7 builds the batch with counts, codes, names and plugin file lines
-- only. This writes it again field by field, and keeps a string only when
-- it matches the collector's own pattern, so nothing else can be sent.

local Reports = {}

--- The body's format; the collector refuses formats it does not know.
Reports.SCHEMA = 1
--- The collector takes at most 64 KB; stay under it.
Reports.MAX_BYTES = 60000
--- The largest count the collector takes.
Reports.MAX_COUNT = 1000000
--- The statuses that refuse a batch for good: sending it again would
--- not help (429: this id already sent one today).
Reports.FINAL = { [400] = true, [413] = true, [415] = true, [422] = true, [429] = true }

local function matches(s: any, pattern: string, max: number): boolean
	return type(s) == "string" and #s >= 1 and #s <= max and string.match(s, pattern) ~= nil
end

local function isName(s: any): boolean
	return matches(s, "^[a-z0-9][a-z0-9_%-]*$", 64)
end

local function isVersion(s: any): boolean
	return matches(s, "^[%w%.%+%-]+$", 64)
end

local function isOs(s: any): boolean
	return matches(s, "^[a-z0-9_%-]+$", 16)
end

local function isCode(s: any): boolean
	return matches(s, "^[a-z0-9_%.%-]+/[a-z0-9_%.%-/]+$", 128)
		and #s >= 3
		and not string.find(s, "//", 1, true)
		and string.sub(s, -1) ~= "/"
end

local function isTool(s: any): boolean
	return matches(s, "^[%w_%.:%-]+$", 64)
end

local function isPoint(s: any): boolean
	return matches(s, "^[a-z0-9_%.:%-]+$", 64)
end

local function isAt(s: any): boolean
	if not matches(s, "^[%w_%./%-]+:%d+$", 128) then
		return false
	end
	local first = string.sub(s, 1, 1)
	return first ~= "/" and not string.find(s, "..", 1, true)
end

local function isFunction(s: any): boolean
	return matches(s, "^[%w_%.:<>%?%-]+$", 64)
end

local function count(n: any): number
	local v = tonumber(n) or 0
	if v ~= v or v < 0 then
		return 0
	end
	return math.min(math.floor(v), Reports.MAX_COUNT)
end

--- {"key": n, ...} for the rows whose key `ok` takes, in key order.
local function tableOf(rows: any, ok: (any) -> boolean): string
	local keys: { string } = {}
	local by: { [string]: number } = {}
	for _, r in (if type(rows) == "table" then rows else {}) do
		if type(r) == "table" and ok(r.Key) and by[r.Key] == nil then
			table.insert(keys, r.Key)
			by[r.Key] = count(r.Count)
		end
	end
	table.sort(keys)
	local parts = table.create(#keys)
	for i, k in keys do
		parts[i] = string.format('"%s":%d', k, by[k])
	end
	return "{" .. table.concat(parts, ",") .. "}"
end

local function framesOf(rows: any): string
	local parts = {}
	for _, f in (if type(rows) == "table" then rows else {}) do
		if type(f) == "table" and isAt(f.At) and isFunction(f.Name) and #parts < 32 then
			local json = string.format('{"at":"%s","fn":"%s","count":%d}', f.At, f.Name, count(f.Count))
			table.insert(parts, json)
		end
	end
	return "[" .. table.concat(parts, ",") .. "]"
end

local function hooksOf(rows: any): string
	local points: { string } = {}
	local by: { [string]: any } = {}
	for _, h in (if type(rows) == "table" then rows else {}) do
		if type(h) == "table" and isPoint(h.Point) and by[h.Point] == nil and #points < 32 then
			table.insert(points, h.Point)
			by[h.Point] = h
		end
	end
	table.sort(points)
	local parts = table.create(#points)
	for i, p in points do
		local h = by[p]
		parts[i] = string.format('"%s":{"faults":%d,"timeouts":%d}', p, count(h.Faults), count(h.Timeouts))
	end
	return "{" .. table.concat(parts, ",") .. "}"
end

--- One plugin's JSON, or nil when its name or version is not one the
--- collector takes.
function Reports.plugin(p: any): string?
	if type(p) ~= "table" or not isName(p.Name) or not isVersion(p.Version) then
		return nil
	end
	local runs = count(p.HealthRuns)
	local errors = math.min(count(p.HealthErrors), runs)
	return string.format(
		'{"name":"%s","version":"%s","errors":{"author":%s,"h7":%s},"frames":%s,"refusals":%s,'
			.. '"health":{"runs":%d,"errors":%d},"hooks":%s}',
		p.Name,
		p.Version,
		tableOf(p.Author, isCode),
		tableOf(p.H7, isCode),
		framesOf(p.Frames),
		tableOf(p.Refusals, isTool),
		runs,
		errors,
		hooksOf(p.Hooks)
	)
end

--- The body for the batch, sent with the install id `id`; nil when there
--- is nothing to send. Plugins past Reports.MAX_BYTES are left out.
function Reports.body(id: string, batch: any): string?
	if type(batch) ~= "table" or not isVersion(batch.H7) or not isOs(batch.Os) then
		return nil
	end
	if not (#id == 32 and string.match(id, "^[0-9a-f]+$")) then
		return nil
	end
	local head = string.format(
		'{"schema":%d,"install_id":"%s","h7":"%s","os":"%s","plugins":[',
		Reports.SCHEMA,
		id,
		batch.H7,
		batch.Os
	)
	local size = #head + 2
	local parts = {}
	local seen: { [string]: boolean } = {}
	for _, p in (if type(batch.Plugins) == "table" then batch.Plugins else {}) do
		local json = Reports.plugin(p)
		local key = if json then p.Name .. "@" .. p.Version else ""
		if json and not seen[key] and #parts < 64 and size + #json + 1 <= Reports.MAX_BYTES then
			seen[key] = true
			table.insert(parts, json)
			size += #json + 1
		end
	end
	if #parts == 0 then
		return nil
	end
	return head .. table.concat(parts, ",") .. "]}"
end

return Reports
