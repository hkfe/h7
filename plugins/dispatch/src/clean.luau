--!strict
-- Cleanup: the worktree and branch of each dispatch whose pull request (the
-- App's or yours) is merged or closed go, unless it has uncommitted
-- changes, commits its pull request does not have, or a thread still works
-- in it (kept and reported). It runs when the plugin loads, and for
-- `/dispatch status` and `/dispatch clean`.

local Git = h7:GetService("Git")
local Sessions = h7:GetService("Sessions")
local Workspace = h7:GetService("Workspace")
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

--- The clones dispatch worktrees come from, one per main repository: the
--- clone setting, and every folder your threads run in that is in a clone
--- of the repo. Each is given to Git by that folder (in $workspace), not by
--- its main repository, which is outside it for a chat in a linked worktree.
--- An agent's own worktree is used only when no other folder is: cleanup
--- may remove it.
function M.clones(repo: string): { Agent.Clone }
	local out: { Agent.Clone } = {}
	local seen: { [string]: Agent.Clone } = {}
	local function agents_own(folder: string, main: string): boolean
		local prefix = same_path(main) .. ".worktrees/dispatch/"
		return string.sub(same_path(folder), 1, #prefix) == prefix
	end
	local function add(folder: string, main: string)
		local key = same_path(main)
		local had = seen[key]
		if not had then
			local clone = { folder = folder, main = main }
			seen[key] = clone
			table.insert(out, clone)
		elseif agents_own(had.folder, main) and not agents_own(folder, main) then
			had.folder = folder
		end
	end
	local configured = Agent.configured(repo)
	if configured then
		add(configured.folder, configured.main)
	end
	for _, folder in Workspace.Folders:Get() do
		local status = Git:Status(folder.Path):Await()
		if status and Prompt.same_repo(status.Remote, repo) then
			add(folder.Path, status.MainRoot or status.Root)
		end
	end
	return out
end

-- Folders someone still works in: a background thread still running, or
-- any thread at work, waiting or on screen (the user carries on in an
-- agent's thread after its run ended).
local function live_folders(): { [string]: boolean }
	local live: { [string]: boolean } = {}
	for _, s in Sessions.All:Get() do
		local state = s.State:Get()
		local running = s.Background ~= nil and state ~= "ended" and state ~= "dormant"
		if running or state == "busy" or state == "waiting" or s.Windows:Get() > 0 then
			live[same_path(s.Cwd)] = true
		end
	end
	return live
end

-- Checks one dispatch worktree and removes it, and its branch, when it
-- may go; adds what it did to `result`.
local function clean_one(repo: string, folder: string, tree: Worktree, n: number, result: Result)
	local branch = Prompt.branch(n)
	local function keep(why: string)
		table.insert(result.kept, { n = n, why = why })
	end
	if live_folders()[same_path(tree.Path)] then
		return keep("agent still running")
	end
	-- This dispatch's only: `--head` matches the branch name in any fork.
	local found = Shared.dispatch_prs(repo, branch, "state,headRefOid", "")
	if not Shared.ok(found) then
		return keep("could not read its pull request: " .. Shared.why(found))
	end
	local listed = (found.result :: RunResult).Stdout
	local states: { [string]: boolean } = {}
	for state in string.gmatch(listed, "\"state\"%s*:%s*\"(%u+)\"") do
		states[state] = true
	end
	if states.OPEN then
		return keep("pull request open")
	elseif not (states.MERGED or states.CLOSED) then
		return keep("no pull request yet")
	end
	if tree.Dirty then
		return keep("uncommitted changes")
	end
	-- The commits of the worktree and its branch that no pull request of
	-- the branch has: work never pushed, which removing them would lose. A
	-- Prunable worktree's folder is gone: only its branch is left, read
	-- from the clone's folder.
	local gone = tree.Prunable == true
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
	local counted = Shared.run("git", unpushed, { cwd = if gone then folder else tree.Path })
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
		table.insert(result.removed, n)
		Git:DeleteBranch(folder, branch, true):Await()
		return
	end
	local _, err = Git:RemoveWorktree(folder, tree.Path):Await()
	if err then
		return keep("git worktree remove failed: " .. Shared.because(err))
	end
	table.insert(result.removed, n)
	Git:DeleteBranch(folder, branch, true):Await()
	Git:PruneWorktrees(folder):Await()
end

-- One cleanup at a time: callers that come while it runs wait for its result.
local current: Future<Result>? = nil

local function work(): Result
	local result: Result = { removed = {}, kept = {} }
	local repo = Shared.repo()
	local seen: { [number]: boolean } = {}
	for _, clone in M.clones(repo) do
		local trees = Git:Worktrees(clone.folder):Await()
		for _, tree in trees or {} do
			local n = tonumber(string.match(tree.Branch or "", "^dispatch/(%d+)$"))
			-- Only dispatch's own worktree: the same branch checked out
			-- elsewhere (say by `gh pr checkout`) is yours.
			local own = n and same_path(tree.Path) == same_path(Agent.worktree(clone.main, n))
			if n and own and not seen[n] and not tree.Main then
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
	local f = current
	if not f then
		f = Tasks:Spawn(function(): Result
			local ok, result = pcall(work)
			current = nil
			if not ok then
				error(result, 0)
			end
			return result
		end)
		current = f
	end
	local result, err = (f :: Future<Result>):Await()
	if not result then
		error(err, 0)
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
