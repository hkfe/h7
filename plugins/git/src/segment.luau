--!strict
-- What the status segment says for a status (pure):
--
--   main                       clean, in step with its upstream
--   feature/login ●3 ↑2 ↓1     3 changed files, 2 to push, 1 to pull
--   detached ●                 a detached head, changed, counts off
--   main !2                    2 conflicted files

local M = {}

export type Part = { Text: string, Tone: string }

export type Options = { Counts: boolean, AheadBehind: boolean }

--- The status as the Git service gives it (GitStatus).
export type Status = {
	Branch: string?,
	Ahead: number,
	Behind: number,
	Staged: number,
	Unstaged: number,
	Untracked: number,
	Conflicted: number,
	Detached: boolean,
}

local function part(text: string, tone: string): Part
	return { Text = text, Tone = tone }
end

--- The parts, left to right; empty outside a repository.
function M.parts(status: Status?, opts: Options): { Part }
	if not status then
		return {}
	end
	local parts: { Part } = {}
	local name = if status.Detached or not status.Branch then "detached" else status.Branch
	table.insert(parts, part(name, "dim"))
	if status.Conflicted > 0 then
		table.insert(parts, part("!" .. status.Conflicted, "error"))
	end
	-- 0.6 counts staged and unstaged apart: a partly staged file is in both.
	local changed = status.Staged + status.Unstaged + status.Untracked
	if changed > 0 then
		table.insert(parts, part(if opts.Counts then "●" .. changed else "●", "accent"))
	end
	if opts.AheadBehind then
		if status.Ahead > 0 then
			table.insert(parts, part("↑" .. status.Ahead, "dim"))
		end
		if status.Behind > 0 then
			table.insert(parts, part("↓" .. status.Behind, "warn"))
		end
	end
	return parts
end

--- A mount id for a thread's segment: one address segment, at most 128 bytes.
function M.id(thread: string): string
	local id = "branch-" .. string.gsub(thread, "[^%w]", "-")
	return string.sub(id, 1, 128)
end

return M
