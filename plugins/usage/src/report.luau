--!strict
-- The pure parts: rows summed by day, model or plugin, and how numbers read;
-- and a store write that makes room when the store is full.

local Prices = require("./prices")

local M = {}

--- A cost that may be an estimate or lack some prices.
export type Cost = {
	--- nil when no row had a price.
	cost: number?,
	--- Some of it comes from list prices.
	estimated: boolean,
	--- Some rows had no price.
	partial: boolean,
}

export type Group = Cost & {
	id: string,
	name: string,
	tokens: number,
	--- Thread groups: its turns; plugin groups: its calls.
	count: number,
}

function M.total(row: UsageRow): number
	return row.InputTokens + row.OutputTokens + row.CacheCreationTokens + row.CacheReadTokens
end

--- 950, 1.2k, 12k, 1.2M, 3.4B.
function M.short(n: number): string
	if n >= 1e9 then
		return string.format("%.1fB", n / 1e9)
	elseif n >= 1e6 then
		return string.format("%.1fM", n / 1e6)
	elseif n >= 1e4 then
		return string.format("%dk", math.floor(n / 1e3 + 0.5))
	elseif n >= 1e3 then
		return string.format("%.1fk", n / 1e3)
	end
	return tostring(math.floor(n))
end

--- Add a cost; a missing one marks the sum partial.
function M.addCost(into: Cost, cost: number?, estimated: boolean)
	if cost ~= nil then
		into.cost = (into.cost or 0) + cost
	end
	into.estimated = into.estimated or estimated
	into.partial = into.partial or cost == nil
end

--- "$1.50", "est. $1.50", "$1.50+" with prices missing, "?" with none.
function M.money(c: Cost): string
	if c.cost == nil then
		return "?"
	end
	local text = string.format("$%.2f", c.cost)
	if c.estimated then
		text = "est. " .. text
	end
	if c.partial then
		text ..= "+"
	end
	return text
end

local function group(groups: { Group }, by: { [string]: Group }, name: string): Group
	local found = by[name]
	if found == nil then
		local made: Group =
			{ id = name, name = name, tokens = 0, count = 0, cost = nil, estimated = false, partial = false }
		found = made
		by[name] = made
		table.insert(groups, made)
	end
	return found
end

--- History rows by "day" (newest first) or "model" (most tokens first).
function M.rollup(rows: { UsageRow }, by: "day" | "model"): { Group }
	local groups: { Group } = {}
	local index: { [string]: Group } = {}
	for _, row in rows do
		local g = group(groups, index, if by == "day" then row.Day else row.Model)
		g.tokens += M.total(row)
		M.addCost(g, Prices.cost(row), true)
	end
	table.sort(groups, function(a: Group, b: Group): boolean
		if by == "day" then
			return a.name > b.name
		end
		if a.tokens ~= b.tokens then
			return a.tokens > b.tokens
		end
		return a.name < b.name
	end)
	return groups
end

--- Model calls by plugin, most calls first. Costs are what the backend
--- reported for each call, an estimate like every cost here.
function M.plugins(rows: { PluginUsageRow }): { Group }
	local groups: { Group } = {}
	local index: { [string]: Group } = {}
	for _, row in rows do
		local g = group(groups, index, row.Plugin)
		g.tokens += row.InputTokens + row.OutputTokens
		g.count += row.Calls
		M.addCost(g, row.CostUsd, true)
	end
	table.sort(groups, function(a: Group, b: Group): boolean
		if a.count ~= b.count then
			return a.count > b.count
		end
		return a.name < b.name
	end)
	return groups
end

--- The sum of groups' tokens and costs.
function M.sum(groups: { Group }): (number, Cost)
	local tokens = 0
	local all: Cost = { cost = nil, estimated = false, partial = false }
	for _, g in groups do
		tokens += g.tokens
		M.addCost(all, g.cost, g.estimated)
		all.partial = all.partial or g.partial
	end
	return tokens, all
end

--- The count oldest keys of times (Unix ms by key), oldest first, leaving
--- out keep. Equal times go by key.
function M.oldest(times: { [string]: number }, count: number, keep: string?): { string }
	local keys: { string } = {}
	for key in times do
		if key ~= keep then
			table.insert(keys, key)
		end
	end
	table.sort(keys, function(a: string, b: string): boolean
		if times[a] ~= times[b] then
			return times[a] < times[b]
		end
		return a < b
	end)
	return table.move(keys, 1, math.min(count, #keys), 1, {})
end

--- store:Set(key, value). A full store (h7/store_quota) gets makeRoom() and
--- one more try. false if the value still did not fit.
function M.setOrMakeRoom<T>(store: Store<T>, key: string, value: T, makeRoom: () -> ()): boolean
	local ok, err = store:Set(key, value)
	if not ok and err and err.code == "h7/store_quota" then
		makeRoom()
		ok = store:Set(key, value)
	end
	return ok
end

return M
