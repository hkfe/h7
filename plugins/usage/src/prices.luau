--!strict
-- prices: list prices in US dollars per million tokens, to estimate
-- what Claude's replies cost. They are estimates: a subscription is not
-- billed by the token, and prices change. Edit them here.
--
-- `models` is matched against the start of a reply's model id (the
-- longest match wins), so "claude-opus-4-8" also covers a dated id. When
-- a row gives no cache prices, a cache write costs 1.25 times the input
-- price and a cache read 0.1 times.

export type Price = { input: number, output: number, cache_read: number?, cache_write: number? }

local M = {}

local MODELS: { [string]: Price } = {
	["claude-fable-5-2"] = { input = 8, output = 40, cache_read = 0.2 },
	["claude-mythos-5-2"] = { input = 8, output = 40, cache_read = 0.2 },
	["claude-fable-5-1"] = { input = 10, output = 50 },
	["claude-mythos-5-1"] = { input = 10, output = 50 },
	["claude-fable-5"] = { input = 10, output = 50 },
	["claude-opus-5-5"] = { input = 4, output = 20, cache_read = 0.2 },
	["claude-opus-5"] = { input = 5, output = 25 },
	["claude-opus-4-8"] = { input = 5, output = 25 },
	["claude-opus-4-7"] = { input = 5, output = 25 },
	["claude-opus-4-6"] = { input = 5, output = 25 },
	["claude-opus-4-5"] = { input = 5, output = 25 },
	["claude-sonnet-5-5"] = { input = 2, output = 10, cache_read = 0.1 },
	["claude-sonnet-5"] = { input = 2, output = 10 },
	["claude-sonnet-4"] = { input = 3, output = 15 },
	["claude-haiku-5-5"] = { input = 0.1, output = 0.5 },
	["claude-haiku-4-5"] = { input = 1, output = 5 },
}
M.models = MODELS

-- The price row for a model id, or nil when none matches.
function M.find(model: string): Price?
	local best: Price?, length = nil, 0
	for prefix, row in MODELS do
		if #prefix > length and string.sub(model, 1, #prefix) == prefix then
			best, length = row, #prefix
		end
	end
	return best
end

-- What a usage row cost in US dollars, or nil for a model without a price.
function M.cost(row: HistoryUsageRow): number?
	local price = M.find(row.Model)
	if not price then
		return nil
	end
	local write = price.cache_write or price.input * 1.25
	local read = price.cache_read or price.input * 0.1
	return (
		row.InputTokens * price.input
		+ row.OutputTokens * price.output
		+ row.CacheCreationTokens * write
		+ row.CacheReadTokens * read
	) / 1e6
end

return M
