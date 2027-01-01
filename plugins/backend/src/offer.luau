--!strict
-- What the offer to change the agent at a usage limit goes by: which limit
-- a thread's agent spoke of, whether it was offered already, and the words.

local M = {}

-- From how much of a window used (0 to 1) a limit is near.
M.NEAR = 0.9

local HOUR = 60 * 60 * 1000
-- How long a window lasts: an offer for a limit with no reset time counts
-- that long.
local LASTS: { [string]: number } = { session = 5 * HOUR, weekly = 7 * 24 * HOUR, plan = 5 * HOUR }
-- Reset times creep a little.
local CREEP = 5 * 60 * 1000

local WINDOW: { [string]: string } = { session = "5-hour limit", weekly = "weekly limit", plan = "usage limit" }

export type Limit = {
	backend: string,
	window: "session" | "weekly" | "plan",
	-- Turns are refused; else it is near.
	reached: boolean,
	used: number?,
	resets: number?,
}

-- When the offers made stop to count (Unix ms), by `key`.
export type Made = { [string]: number }

-- The limit `limits` of `backend` speaks of, if one is near or reached.
function M.limitOf(backend: string, limits: UsageLimits?, now: number): Limit?
	if not limits then
		return nil
	end
	local session, weekly = limits.Session or 0, limits.Weekly or 0
	local longer = weekly >= session
	local used = math.max(session, weekly)
	if limits.Limited then
		if limits.ResetsAtMs and limits.ResetsAtMs <= now then
			return nil
		end
		return {
			backend = backend,
			window = if used < 1 then "plan" elseif longer then "weekly" else "session",
			reached = true,
			resets = limits.ResetsAtMs,
		}
	end
	if used < M.NEAR then
		return nil
	end
	-- H7 knows the reset time only once turns are refused.
	return {
		backend = backend,
		window = if longer then "weekly" else "session",
		reached = false,
		used = used,
	}
end

local function key(limit: Limit, reached: boolean): string
	return limit.backend .. "/" .. (if reached then "reached" else "near/" .. limit.window)
end

-- Whether some thread offered this already. Once a limit is reached, that
-- one is near is no news.
function M.wasMade(made: Made, limit: Limit, now: number): boolean
	local function counts(reached: boolean): boolean
		return (made[key(limit, reached)] or 0) > now
	end
	return counts(true) or (not limit.reached and counts(false))
end

-- `made` with an offer for `limit`, and without those that count no more.
function M.make(made: Made, limit: Limit, now: number): Made
	local out: Made = {}
	for k, ends in made do
		if ends > now then
			out[k] = ends
		end
	end
	out[key(limit, limit.reached)] = if limit.resets then limit.resets + CREEP else now + LASTS[limit.window]
	return out
end

-- `made` without the offer for `limit`: another thread may make it.
function M.forget(made: Made, limit: Limit): Made
	local out = table.clone(made)
	out[key(limit, limit.reached)] = nil
	return out
end

function M.percent(share: number): string
	return string.format("%d%%", math.floor(share * 100 + 0.5))
end

-- "Claude Code has used 91% of its 5-hour limit".
function M.said(limit: Limit, name: string): string
	if limit.reached or not limit.used then
		return name .. " has reached its " .. WINDOW[limit.window]
	end
	return name .. " has used " .. M.percent(limit.used) .. " of its " .. WINDOW[limit.window]
end

-- How much of its plan an agent has left (0 to 1), if `usage` says.
function M.left(usage: UsageLimits?): number?
	if not usage then
		return nil
	end
	if usage.Limited then
		return 0
	end
	if not usage.Session and not usage.Weekly then
		return nil
	end
	return math.max(0, 1 - math.max(usage.Session or 0, usage.Weekly or 0))
end

return M
