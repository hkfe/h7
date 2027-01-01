--!strict
-- The pure parts of telemetry: the total, what to send, the wait after a
-- failure and the payload. No H7 calls here, so specs test them directly.

local Count = {}

--- The payload's format. Raise it when a field changes; the counter
--- refuses formats it does not know.
Count.SCHEMA = 1
--- The most tokens one send carries. A larger backlog (H7 offline for a
--- long time) is cut to this and the rest is dropped, never sent later.
Count.MAX_TOKENS = 1e9
--- Time between sends.
Count.HOUR_MS = 3600000
--- The question is asked again at most this often while unanswered.
Count.DAY_MS = 86400000
--- The first wait after a failure; it doubles, up to a day.
Count.RETRY_MS = 300000

--- Input plus output tokens over every row of Usage:Days.
function Count.total(rows: { any }): number
	local sum = 0
	for _, r in rows do
		local input = tonumber(r.InputTokens) or 0
		local output = tonumber(r.OutputTokens) or 0
		sum += math.max(0, math.floor(input)) + math.max(0, math.floor(output))
	end
	return sum
end

export type Plan = {
	--- Tokens to send now; 0 sends nothing.
	tokens: number,
	--- What "sent" becomes once the send worked (or at once when tokens is 0).
	mark: number,
}

--- What to send, given the total now and the total at the last send.
--- A total below the mark (the usage index was rebuilt smaller) moves the
--- mark down and sends nothing. A backlog over MAX_TOKENS is cut.
function Count.plan(total: number, sent: number): Plan
	if total <= sent then
		return { tokens = 0, mark = total }
	end
	return { tokens = math.min(total - sent, Count.MAX_TOKENS), mark = total }
end

--- The wait after the n-th failure in a row (n >= 1).
function Count.backoff(n: number): number
	local wait = Count.RETRY_MS * 2 ^ math.max(0, n - 1)
	return math.min(wait, Count.DAY_MS)
end

local HEX = "0123456789abcdef"

--- 32 hex digits from `draw`, which returns a whole number from 0 to 15.
--- The id is random: it is never made from the user, the machine or time.
function Count.newId(draw: () -> number): string
	local out = table.create(32)
	for i = 1, 32 do
		local n = draw() % 16
		out[i] = string.sub(HEX, n + 1, n + 1)
	end
	return table.concat(out)
end

--- Whether s looks like an id newId made.
function Count.isId(s: string?): boolean
	return s ~= nil and #s == 32 and string.match(s, "^[0-9a-f]+$") ~= nil
end

--- The JSON body, written by hand so every number is a whole number.
function Count.body(id: string, tokens: number, version: string): string
	local safe = string.gsub(version, "[^%w%.%-%+]", "")
	return string.format(
		'{"schema":%d,"install_id":"%s","tokens":%d,"version":"%s"}',
		Count.SCHEMA,
		id,
		math.floor(tokens),
		string.sub(safe, 1, 64)
	)
end

return Count
