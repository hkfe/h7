--!strict
-- What the top-right segment says for a status (pure):
--
--   main                       clean, in step with its upstream
--   feature/login ●3 ↑2 ↓1     3 changed files, 2 to push, 1 to pull
--   @3f9a2c1 ●                 detached at a commit, changed, counts off
--   main rebasing !2           a rebase with 2 conflicted files

local M = {}

export type Part = { Text: string, Color: Token, Bold: boolean? }

export type Options = { Counts: boolean, AheadBehind: boolean }

local OPERATION = {
	rebase = "rebasing",
	merge = "merging",
	["cherry-pick"] = "picking",
	bisect = "bisecting",
}

--- The parts, left to right; empty outside a repository.
function M.parts(status: GitStatus?, opts: Options): { Part }
	if not status then
		return {}
	end
	local parts: { Part } = {}
	local name = if status.Branch then status.Branch else "@" .. string.sub(status.Head, 1, 7)
	table.insert(parts, { Text = name, Color = "t2" })
	if status.Operation then
		table.insert(parts, { Text = OPERATION[status.Operation], Color = "warn" })
	end
	if status.Conflicted > 0 then
		table.insert(parts, { Text = "!" .. status.Conflicted, Color = "err", Bold = true })
	end
	-- Changed counts each file once: Staged and Unstaged overlap (a partly
	-- staged file is in both), so adding them up would count it twice.
	if status.Changed > 0 then
		table.insert(parts, { Text = if opts.Counts then "●" .. status.Changed else "●", Color = "accent" })
	end
	if opts.AheadBehind and status.Upstream then
		if status.Ahead > 0 then
			table.insert(parts, { Text = "↑" .. status.Ahead, Color = "t2" })
		end
		if status.Behind > 0 then
			table.insert(parts, { Text = "↓" .. status.Behind, Color = "warn" })
		end
	end
	return parts
end

return M
