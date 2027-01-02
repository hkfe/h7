--!strict
-- The pure parts: rows summed by day or model, and how numbers read.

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

function M.total(row: HistoryUsageRow): number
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

--- A cost as the panel lists it under a note that says it is an estimate:
--- "$1.50", "$1.50+" with prices missing, "?" with none.
function M.price(c: Cost): string
	return M.money({ cost = c.cost, estimated = false, partial = c.partial })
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
function M.rollup(rows: { HistoryUsageRow }, by: "day" | "model"): { Group }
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

--- What the agents reported for H7's own turns (Usage:Days rows), by
--- model, most tokens first. count is the turns. The costs are the
--- agents' own, not list prices.
function M.reported(rows: { UsageDayUsage }): { Group }
	local groups: { Group } = {}
	local index: { [string]: Group } = {}
	for _, row in rows do
		local g = group(groups, index, row.Model)
		g.tokens += row.InputTokens + row.OutputTokens + row.CacheReadTokens + row.CacheWriteTokens
		g.count += row.Turns
		M.addCost(g, row.CostUsd, false)
	end
	table.sort(groups, function(a: Group, b: Group): boolean
		if a.tokens ~= b.tokens then
			return a.tokens > b.tokens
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

--- Tokens and cost of the rows from day `from` (a UTC "YYYY-MM-DD") on.
function M.since(rows: { HistoryUsageRow }, from: string): (number, Cost)
	local tokens = 0
	local all: Cost = { cost = nil, estimated = false, partial = false }
	local any = false
	for _, row in rows do
		if row.Day >= from then
			any = true
			tokens += M.total(row)
			M.addCost(all, Prices.cost(row), true)
		end
	end
	if not any then
		-- Nothing on those days costs nothing, not "?".
		all.cost = 0
	end
	return tokens, all
end

--- `part` of `whole` as a share: "72%", "<1%" for a sliver, "" with no whole.
function M.share(part: number, whole: number): string
	if whole <= 0 then
		return ""
	end
	local pct = part * 100 / whole
	if pct > 0 and pct < 1 then
		return "<1%"
	end
	return string.format("%d%%", math.floor(pct + 0.5))
end

local WEEKDAYS = { "Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat" }
local MONTHS = { "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec" }

--- A UTC day as people say it: "today", "yesterday", else "Mon 28 Dec".
--- `today` and `yesterday` are UTC "YYYY-MM-DD" days.
function M.dayLabel(day: string, today: string, yesterday: string): string
	if day == today then
		return "today"
	elseif day == yesterday then
		return "yesterday"
	end
	local ys, ms, ds = string.match(day, "^(%d+)-(%d+)-(%d+)$")
	local y, m, d = tonumber(ys), tonumber(ms), tonumber(ds)
	if y == nil or m == nil or d == nil then
		return day
	end
	if m < 1 or m > 12 then
		return day
	end
	-- The weekday by Sakamoto's method: no clock or time zone needed.
	local t = { 0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4 }
	local yy = if m < 3 then y - 1 else y
	local w = (yy + yy // 4 - yy // 100 + yy // 400 + t[m] + d) % 7
	return string.format("%s %02d %s", WEEKDAYS[w + 1], d, MONTHS[m])
end

return M
