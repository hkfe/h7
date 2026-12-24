--!strict
-- The status line's arithmetic, kept apart from the drawing so tests can
-- check it without a window.

local M = {}

--- Cells of a `cells`-wide meter that are on at `percent`: at least one
--- above 0, all of them at 100.
function M.meterOn(percent: number, cells: number): number
	local on = math.floor(percent / 100 * cells + 0.5)
	if percent > 0 then
		on = math.max(on, 1)
	end
	return math.min(on, cells)
end

--- How full the context is, 0 to 100, or nil when the window is unknown.
function M.percent(used: number?, window: number?): number?
	if not window or window <= 0 then
		return nil
	end
	local u = math.min(used or 0, window)
	return math.floor(u * 100 / window + 0.5)
end

--- 950, 12k.
function M.tokens(n: number): string
	return if n >= 1000 then string.format("%dk", math.floor(n / 1000 + 0.5)) else tostring(math.floor(n))
end

--- What a subagent says about itself, read once.
export type AgentNow = { State: SubagentState, StartedAtMs: number, EndedAtMs: number? }

export type Batch = { Done: number, Failed: number, EndedAtMs: number }

--- The latest batch of subagents: those whose runs overlap, the last of
--- them ending at EndedAtMs. nil with no subagents.
function M.lastBatch(agents: { AgentNow }): Batch?
	local sorted = table.clone(agents)
	table.sort(sorted, function(a: AgentNow, b: AgentNow): boolean
		return a.StartedAtMs < b.StartedAtMs
	end)
	local batch: Batch? = nil
	for _, agent in sorted do
		local ended = agent.EndedAtMs or agent.StartedAtMs
		if batch == nil or agent.StartedAtMs > batch.EndedAtMs then
			batch = { Done = 0, Failed = 0, EndedAtMs = ended }
		end
		local b = batch :: Batch
		b.EndedAtMs = math.max(b.EndedAtMs, ended)
		if agent.State == "failed" then
			b.Failed += 1
		else
			b.Done += 1
		end
	end
	return batch
end

--- Where a part shown until `endsAt` is at `now`: "shown" plain,
--- "fading" in its last `fadeMs` (fade_out runs from when it is first
--- drawn, so it is put on only then), "gone" once its time is up.
function M.phase(now: number, endsAt: number, fadeMs: number): "shown" | "fading" | "gone"
	if now >= endsAt then
		return "gone"
	elseif now >= endsAt - fadeMs then
		return "fading"
	end
	return "shown"
end

--- "5h 82%" from 80% of the 5-hour window, in warn from 95%; nil below.
function M.limit(share: number?): (string?, boolean)
	if not share or share < 0.8 then
		return nil, false
	end
	return string.format("5h %d%%", math.floor(share * 100 + 0.5)), share >= 0.95
end

return M
