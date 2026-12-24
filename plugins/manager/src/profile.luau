--!strict
-- The Profile tab's text (pure, spec 15.6): each plugin's costs as a row,
-- the sorts, the startup line and a plugin's slowest handlers.
--
--   startup: 5.9 ms (eager 2)  sorted by load
--   plugin  load    trigger         calls  p95     max    heap     recomp/s
--   usage   6.0 ms  command:/usage  3      9.8 ms  41 ms  1.1 MiB  0
--   agents  4.1 ms  start (eager)   1 204  2.1 ms  11 ms  2.3 MiB  4

local Rows = require("./rows")

local M = {}

--- The sorts o cycles through, in order.
M.SORTS = { "load", "total", "p95", "heap" }

local EAGER = "start (eager)"

export type Row = {
	Name: string,
	Load: string,
	Trigger: string,
	Calls: string,
	P95: string,
	Max: string,
	Heap: string,
	Recomputes: string,
}

--- The sort after s.
function M.nextSort(s: string): string
	local at = table.find(M.SORTS, s) or 0
	return M.SORTS[at % #M.SORTS + 1]
end

--- A count with its thousands apart: "1 204".
function M.count(n: number): string
	local s = tostring(math.floor(n))
	local out = string.reverse((string.gsub(string.reverse(s), "(%d%d%d)", "%1 ")))
	return (string.gsub(out, "^ ", ""))
end

--- A rate: one decimal under 10, else a whole number.
function M.rate(n: number): string
	-- Round to one decimal first, so 9.96 reads "10", not "10.0".
	local r = math.floor(n * 10 + 0.5) / 10
	if r < 10 and r ~= math.floor(r) then
		return string.format("%.1f", r)
	end
	return tostring(math.floor(n + 0.5))
end

--- Bytes in MiB, one decimal.
function M.mib(bytes: number): string
	return string.format("%.1f MiB", bytes / 1048576)
end

local function maxOf(c: PluginCost): number?
	local most: number? = nil
	for _, e in c.Entries do
		if most == nil or e.MaxMs > most then
			most = e.MaxMs
		end
	end
	return most
end

-- The number a sort compares; nil sorts last.
local function key(c: PluginCost, sort: string): number?
	if sort == "total" then
		return c.TotalMs
	elseif sort == "p95" then
		return c.P95Ms
	elseif sort == "heap" then
		return c.MemoryBytes
	end
	return c.LoadMs
end

--- Every plugin's row, highest first by sort ("load", "total", "p95" or
--- "heap"); those without a value last, then by name.
function M.rows(costs: { [string]: PluginCost }, sort: string): { Row }
	local names: { string } = {}
	for name in costs do
		table.insert(names, name)
	end
	table.sort(names, function(a: string, b: string): boolean
		local ka, kb = key(costs[a], sort), key(costs[b], sort)
		if ka ~= kb then
			if ka == nil or kb == nil then
				return kb == nil
			end
			return ka > kb
		end
		return a < b
	end)
	local out: { Row } = {}
	for _, name in names do
		local c = costs[name]
		table.insert(out, {
			Name = name,
			Load = Rows.ms(c.LoadMs),
			Trigger = c.Trigger or "not loaded",
			Calls = M.count(c.Calls),
			P95 = Rows.ms(c.P95Ms),
			Max = Rows.ms(maxOf(c)),
			Heap = M.mib(c.MemoryBytes),
			Recomputes = M.rate(c.RecomputesPerSec),
		})
	end
	return out
end

--- "startup: 38 ms (eager 9)": the load time of the plugins loaded at
--- start, and how many; nil when none was.
function M.startup(costs: { [string]: PluginCost }): string?
	local total, n = 0, 0
	for _, c in costs do
		if c.Trigger == EAGER then
			total += c.LoadMs or 0
			n += 1
		end
	end
	if n == 0 then
		return nil
	end
	return "startup: " .. Rows.ms(total) .. " (eager " .. n .. ")"
end

--- A plugin's entries, the most time spent first, then by name.
function M.handlers(c: PluginCost): { EntryCost }
	local out = table.clone(c.Entries)
	table.sort(out, function(a: EntryCost, b: EntryCost): boolean
		if a.TotalMs ~= b.TotalMs then
			return a.TotalMs > b.TotalMs
		end
		return a.Name < b.Name
	end)
	return out
end

return M
