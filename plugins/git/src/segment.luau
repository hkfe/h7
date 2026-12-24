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

local OPERATION: { [string]: string } = {
	rebase = "rebasing",
	merge = "merging",
	["cherry-pick"] = "picking",
	bisect = "bisecting",
}

local function part(text: string, color: Token, bold: boolean?): Part
	return { Text = text, Color = color, Bold = bold }
end

--- The parts, left to right; empty outside a repository.
function M.parts(status: GitStatus?, opts: Options): { Part }
	if not status then
		return {}
	end
	local parts: { Part } = {}
	local name = if status.Branch then status.Branch else "@" .. string.sub(status.Head, 1, 7)
	table.insert(parts, part(name, "t2"))
	if status.Operation then
		table.insert(parts, part(OPERATION[status.Operation], "warn"))
	end
	if status.Conflicted > 0 then
		table.insert(parts, part("!" .. status.Conflicted, "err", true))
	end
	-- Changed counts each file once: Staged and Unstaged overlap (a partly
	-- staged file is in both), so adding them up would count it twice.
	if status.Changed > 0 then
		table.insert(parts, part(if opts.Counts then "●" .. status.Changed else "●", "accent"))
	end
	if opts.AheadBehind and status.Upstream then
		if status.Ahead > 0 then
			table.insert(parts, part("↑" .. status.Ahead, "t2"))
		end
		if status.Behind > 0 then
			table.insert(parts, part("↓" .. status.Behind, "warn"))
		end
	end
	return parts
end

return M
