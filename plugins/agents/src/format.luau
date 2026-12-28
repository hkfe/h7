--!strict
-- The small formatting the subagent cards need (pure).

local M = {}

-- One decimal, halves up: %.1f alone rounds 1.25 to 1.2.
local function tenths(x: number): string
	return string.format("%.1f", math.floor(x * 10 + 0.5) / 10)
end

--- 950, 8.2k, 12k, 1.3M.
function M.short(n: number): string
	if n >= 1e6 then
		return tenths(n / 1e6) .. "M"
	elseif n >= 1e4 then
		return string.format("%dk", math.floor(n / 1e3 + 0.5))
	elseif n >= 1e3 then
		return tenths(n / 1e3) .. "k"
	end
	return tostring(math.floor(n))
end

--- "14 tools · 8.2k tokens".
function M.counts(tools: number, tokens: number): string
	return string.format("%d %s · %s tokens", tools, if tools == 1 then "tool" else "tools", M.short(tokens))
end

--- Completed todos and all of them.
function M.progress(todos: { Todo }): (number, number)
	local done = 0
	for _, todo in todos do
		if todo.Status == "completed" then
			done += 1
		end
	end
	return done, #todos
end

--- "3:40".
function M.clock(ms: number): string
	local s = math.max(0, math.floor(ms / 1000))
	return string.format("%d:%02d", s // 60, s % 60)
end

return M
