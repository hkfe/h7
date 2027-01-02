--!strict
-- Cleanup: the worktree and branch of each dispatch whose pull request (the
-- App's or yours) is merged or closed go, unless it has uncommitted
-- changes, commits its pull request does not have, or its agent still
-- runs (kept and reported). It runs when the plugin loads, and for
-- `/dispatch status` and `/dispatch clean`.

local Git = h7:GetService("Git")
local Tasks = h7:GetService("Tasks")
local Agent = require("./agent")
local Prompt = require("./prompt")
local Shared = require("./shared")

local M = {}

export type Kept = { n: number, why: string }
export type Result = { removed: { number }, kept: { Kept } }

--- A path to compare: forward slashes, lower case, no trailing slash.
local function same_path(path: string): string
	local p = string.lower((string.gsub(path, "\\", "/")))
	return (string.gsub(p, "/+$", ""))
end

--- The clones dispatch worktrees come from, one per main worktree: the
--- clone setting, the clone each kept dispatch was filed from, and the one
--- found this run. Only those: a folder H7 may not run git in (one outside
--- your workspaces) is never tried, so cleanup makes no refusals. A
--- dispatch worktree is used only when no other folder is: cleanup may
--- remove it.
function M.clones(repo: string): { Agent.Clone }
	local out: { Agent.Clone } = {}
	local seen: { [string]: Agent.Clone } = {}
	local function agents_own(folder: string, main: string): boolean
		local prefix = same_path(main) .. "/.worktrees/dispatch-"
		return string.sub(same_path(folder), 1, #prefix) == prefix
	end
	local function add(clone: Agent.Clone)
		local key = same_path(clone.main)
		local had = seen[key]
		if not had then
			seen[key] = clone
			table.insert(out, clone)
		elseif agents_own(had.folder, clone.main) and not agents_own(clone.folder, clone.main) then
			had.folder = clone.folder
		end
	end
	local configured = Agent.configured(repo)
	if configured then
		add(configured)
	end
	local folders: { [string]: boolean } = {}
	local candidates: { string } = {}
	if Shared.folder then
		table.insert(candidates, Shared.folder :: string)
	end
	for _, record in Shared.records() do
		if record.folder and record.repo == repo then
			table.insert(candidates, record.folder :: string)
		end
	end
	for _, folder in candidates do
		if not folders[same_path(folder)] then
			folders[same_path(folder)] = true
			local clone = Agent.at(folder, repo)
			if clone then
				add(clone)
			end
		end
	end
	return out
end

-- Checks one dispatch worktree and removes it, and its branch, when it
-- may go; adds what it did to `result`.
local function clean_one(repo: string, folder: string, tree: any, n: number, result: Result)
	local branch = Prompt.branch(n)
	local function keep(why: string)
		table.insert(result.kept, { n = n, why = why })
	end
	local record = Shared.record(n)
	if record and record.state == "running" then
		return keep("agent still running")
	end
	-- This dispatch's only: `--head` matches the branch name in any fork.
	local found = Shared.dispatch_prs(repo, branch, "state,headRefOid", "", folder)
	if not Shared.ok(found) then
		return keep("could not read its pull request: " .. Shared.why(found))
	end
	local listed = (found.result :: Shared.Result).Stdout
	local states: { [string]: boolean } = {}
	for state in string.gmatch(listed, "\"state\"%s*:%s*\"(%u+)\"") do
		states[state] = true
	end
	if states.OPEN then
		return keep("pull request open")
	elseif not (states.MERGED or states.CLOSED) then
		return keep("no pull request yet")
	end
	-- A worktree whose folder is gone gives no status: only its branch is
	-- left, read from the clone's folder.
	local status = Git:Status(tree.Path):Await()
	local gone = status == nil
	if status and status.Staged + status.Unstaged + status.Untracked > 0 then
		return keep("uncommitted changes")
	end
	-- The commits of the worktree and its branch that no pull request of
	-- the branch has: work never pushed, which removing them would lose.
	local unpushed = { "rev-list", "--count" }
	if not gone then
		table.insert(unpushed, "HEAD")
	end
	table.insert(unpushed, "refs/heads/" .. branch)
	table.insert(unpushed, "--not")
	local heads = #unpushed
	for oid in string.gmatch(listed, "\"headRefOid\"%s*:%s*\"(%x+)\"") do
		table.insert(unpushed, oid)
	end
	if #unpushed == heads then
		return keep("its pull request has no head commit")
	end
	local counted = Shared.git(if gone then folder else tree.Path, unpushed)
	local count = tonumber(string.match(Shared.out(counted) or "", "^(%d+)$"))
	if count == nil then
		return keep("could not compare it with its pull request: " .. Shared.why(counted))
	elseif count > 0 then
		return keep(count .. (if count == 1 then " commit" else " commits") .. " not in its pull request")
	end
	if gone then
		-- git keeps the branch while it records the worktree: prune first.
		local _, err = Git:PruneWorktrees(folder):Await()
		if err then
			return keep("git worktree prune failed: " .. Shared.because(err))
		end
	else
		local _, err = Git:RemoveWorktree(folder, tree.Path):Await()
		if err then
			return keep("git worktree remove failed: " .. Shared.because(err))
		end
	end
	table.insert(result.removed, n)
	Git:DeleteBranch(folder, branch, true):Await()
	Git:PruneWorktrees(folder):Await()
end

-- One cleanup at a time: callers that come while it runs wait for it.
local running = false

local function work(): Result
	local result: Result = { removed = {}, kept = {} }
	local repo = Shared.repo()
	local seen: { [number]: boolean } = {}
	for _, clone in M.clones(repo) do
		local trees = Git:Worktrees(clone.folder):Await()
		for i, tree in trees or {} do
			local n = tonumber(string.match(tree.Branch or "", "^dispatch/(%d+)$"))
			-- Only dispatch's own worktree: the same branch checked out
			-- elsewhere (say by `gh pr checkout`) is yours.
			local own = n and same_path(tree.Path) == same_path(Agent.worktree(clone.main, n))
			if n and own and not seen[n] and i > 1 then
				seen[n] = true
				clean_one(repo, clone.folder, tree, n, result)
			end
		end
	end
	table.sort(result.removed)
	table.sort(result.kept, function(a: Kept, b: Kept): boolean
		return a.n < b.n
	end)
	return result
end

--- Removes the worktrees (and branches) of finished dispatches.
function M.run(): Result
	while running do
		Tasks:Sleep(200):Await()
	end
	running = true
	local ok, result = pcall(work)
	running = false
	if not ok then
		error(result, 0)
	end
	return result
end

--- `removed #12; kept #13 (pull request open)`; with `all` false only the
--- kept ones that need a look.
function M.summary(result: Result, all: boolean): string?
	local parts = {}
	if #result.removed > 0 then
		local list = {}
		for _, n in result.removed do
			table.insert(list, "#" .. n)
		end
		table.insert(parts, "removed " .. table.concat(list, ", "))
	end
	local kept = {}
	for _, k in result.kept do
		local plain = k.why == "pull request open" or k.why == "no pull request yet" or k.why == "agent still running"
		if all or not plain then
			table.insert(kept, string.format("#%d (%s)", k.n, k.why))
		end
	end
	if #kept > 0 then
		table.insert(parts, "kept " .. table.concat(kept, ", "))
	end
	return if #parts > 0 then table.concat(parts, "; ") else nil
end

return M
