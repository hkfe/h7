--!strict
-- worktrees: /wt new <branch> [task], /wt [list], /wt rm <branch>, /wt prune
-- in the git repository of the thread the command ran in.
--
-- Worktrees go in <repo>/.worktrees/<branch>, inside the repository so
-- they stay in your workspace; a .gitignore of "*" inside .worktrees/
-- keeps them out of git status without touching the repository's files.

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Settings = h7:GetService("Settings")
local Git = h7:GetService("Git")
local Exec = h7:GetService("Exec")
local Files = h7:GetService("Files")
local Threads = h7:GetService("Threads")
local Thread = h7:GetService("Thread")

local Json = require("./json")
local Paths = require("./paths")

local USAGE = "usage: /wt [list] · /wt new <branch> [task...] · /wt rm <branch> · /wt prune"
-- At most this many threads are read to find what runs in each worktree.
local MAX_THREADS = 200

local modelSetting = Settings:String("model")

local notes = 0

-- A short note; the client hides it after a few seconds.
local function say(text: string, tone: string?)
	notes += 1
	local id = "note-" .. notes
	UI:Mount({
		Id = id,
		Slot = "toast",
		Render = function()
			return UI.Text({ Text = text, Tone = tone or "normal" })
		end,
	})
	Tasks:Delay(10000, function()
		UI:Unmount(id)
	end)
end

local function why(err: any): string
	return if err and err.message then err.message else "git failed"
end

type Created = { cwd: string, backend: string }

-- thread -> what its first log entry says (cwd "" when unknown).
local created: { [string]: Created } = {}

local function createdOf(thread: string): Created
	local known = created[thread]
	if known then
		return known
	end
	local info: Created = { cwd = "", backend = "" }
	local entry, err = Threads:Transcript(thread, 0, nil, 1):Next()
	if not err and entry and entry.Kind == "thread.created" and entry.Json ~= "" then
		local data = Json.decode(entry.Json)
		if type(data) == "table" then
			local c = if type(data.created) == "table" then data.created else data
			info.cwd = if type(c.cwd) == "string" then c.cwd else ""
			info.backend = if type(c.backend) == "string" then c.backend else ""
		end
	end
	created[thread] = info
	return info
end

type Repo = { thread: string, cwd: string, backend: string, main: string, trees: { any } }

-- The repository of the thread the command ran in, or nil after saying why.
local function repoOf(inv: any): Repo?
	local thread = inv.Thread
	if not thread or thread == "" then
		say("wt: open a thread in a git repository first", "warn")
		return nil
	end
	local c = createdOf(thread)
	if c.cwd == "" then
		say("wt: this thread's folder is not known", "warn")
		return nil
	end
	local trees, err = Git:Worktrees(c.cwd):Await()
	if err or not trees or #trees == 0 then
		if err and err.code == "h7/git_not_repo" then
			say("wt: this thread's folder is not in a git repository", "warn")
		else
			say("wt: " .. why(err), "error")
		end
		return nil
	end
	-- git lists the main worktree first.
	return { thread = thread, cwd = c.cwd, backend = c.backend, main = trees[1].Path, trees = trees }
end

-- The threads made in each of trees' folders (a nested worktree's threads
-- are its own, not its parent's).
local function threadsIn(trees: { any }): { [string]: number }
	local out: { [string]: number } = {}
	local list = Threads:List(nil, MAX_THREADS):Await()
	for _, info in list or {} do
		if not string.find(info.Address, "/agent/", 1, true) then
			local cwd = createdOf(info.Address).cwd
			local best: string? = nil
			for _, t in trees do
				if cwd ~= "" and Paths.inside(cwd, t.Path) and (best == nil or #t.Path > #best) then
					best = t.Path
				end
			end
			if best then
				out[best] = (out[best] or 0) + 1
			end
		end
	end
	return out
end

-- .worktrees/.gitignore with "*": git status leaves .worktrees/ out.
local function ignore(main: string): any
	local path = main .. "/.worktrees/.gitignore"
	local found = Files:Exists(path):Await()
	if found and found.Exists then
		return nil
	end
	local _, err = Files:Write(path, buffer.fromstring("*\n"), true):Await()
	return err
end

local function add(repo: Repo, branch: string, path: string): any
	local _, err = Git:AddWorktree(repo.main, branch, path, nil):Await()
	if not err or not string.find(err.message or "", "already exists", 1, true) then
		return err
	end
	-- An existing branch: check it out there, as git worktree add does.
	local run, failed = Exec:Run("git", { "worktree", "add", "--quiet", path, branch }, repo.main, nil, nil, {}):Await()
	if failed then
		return failed
	end
	if run.Code ~= 0 then
		return { code = "h7/git_failed", message = buffer.tostring(run.Stderr) }
	end
	return nil
end

local function new(inv: any, branch: string, task: string)
	if not Paths.validBranch(branch) then
		say("wt: " .. branch .. " is not a branch name /wt takes", "warn")
		return
	end
	local repo = repoOf(inv)
	if not repo then
		return
	end
	local path = Paths.worktree(repo.main, branch)
	local kept = ignore(repo.main)
	if kept then
		say("wt: " .. why(kept), "error")
		return
	end
	local err = add(repo, branch, path)
	if err then
		say("wt: " .. why(err), "error")
		return
	end
	local message = "worktree " .. branch .. " at " .. path
	if not string.find(task, "%S") then
		say(message .. "\nstart a thread there with /wt new <branch> <task> next time")
		return
	end
	local model = modelSetting:Get()
	local thread, failed = Threads:Create(branch, repo.backend, if model ~= "" then model else nil, path):Await()
	if failed or not thread then
		say(message .. "\ncould not start a thread: " .. why(failed), "error")
		return
	end
	local _, unsent = Thread:At(thread):Send(task, {}):Await()
	if unsent then
		say(message .. "\nstarted thread " .. branch .. ", but it did not take the task: " .. why(unsent), "warn")
		return
	end
	say(message .. "\nstarted thread " .. branch .. " with your task: pick it in the chat list")
end

local function changes(status: any): string
	if not status then
		return ""
	end
	local parts = {}
	local changed = status.Staged + status.Unstaged + status.Untracked
	if changed > 0 then
		table.insert(parts, "●" .. changed)
	end
	if status.Ahead > 0 then
		table.insert(parts, "↑" .. status.Ahead)
	end
	if status.Behind > 0 then
		table.insert(parts, "↓" .. status.Behind)
	end
	return table.concat(parts, " ")
end

local function listId(thread: string): string
	return string.sub("list-" .. string.gsub(thread, "[^%w]", "-"), 1, 128)
end

local function show(inv: any)
	local repo = repoOf(inv)
	if not repo then
		return
	end
	local counts = threadsIn(repo.trees)
	local rows = {}
	for i, t in repo.trees do
		local status = Git:Status(t.Path):Await()
		local name = t.Branch or (if t.Head then "@" .. string.sub(t.Head, 1, 7) else "?")
		local n = counts[t.Path] or 0
		table.insert(rows, {
			if i == 1 then name .. " (main)" else name,
			changes(status),
			t.Path,
			if n > 0 then tostring(n) else "-",
		})
	end
	local id = listId(repo.thread)
	UI:Mount({
		Id = id,
		Slot = "card",
		Target = repo.thread,
		Title = "worktrees",
		Render = function()
			return UI.Stack({
				Children = {
					UI.Table({ Columns = { "branch", "changes", "path", "threads" }, Rows = rows }),
					UI.Button({
						Text = "Close",
						OnPress = function()
							UI:Unmount(id)
						end,
					}),
				},
			})
		end,
	})
end

local function remove(inv: any, branch: string)
	local repo = repoOf(inv)
	if not repo then
		return
	end
	for i, t in repo.trees do
		if t.Branch == branch then
			if i == 1 then
				say("cannot remove the main worktree", "warn")
				return
			end
			for _, other in repo.trees do
				if other.Path ~= t.Path and Paths.inside(other.Path, t.Path) then
					say(branch .. " holds the worktree " .. other.Path .. ": remove that first", "warn")
					return
				end
			end
			local dirty = branch .. " has uncommitted or untracked files: commit, stash or delete them first"
			local status = Git:Status(t.Path):Await()
			if status and status.Staged + status.Unstaged + status.Untracked > 0 then
				say(dirty, "warn")
				return
			end
			local _, failed = Git:RemoveWorktree(repo.main, t.Path):Await()
			if failed then
				say("wt: " .. why(failed), "warn")
				return
			end
			local _, kept = Git:DeleteBranch(repo.main, branch, false):Await()
			if kept then
				say("removed worktree, kept branch " .. branch .. ": " .. why(kept))
				return
			end
			say("removed worktree and branch " .. branch)
			return
		end
	end
	say("no worktree for " .. branch, "warn")
end

local function prune(inv: any)
	local repo = repoOf(inv)
	if not repo then
		return
	end
	local _, err = Git:PruneWorktrees(repo.main):Await()
	if err then
		say("wt: " .. why(err), "error")
		return
	end
	say("pruned the records of worktrees whose folders are gone")
end

Input:Command("wt", function(inv)
	local args = string.match(inv.Args or "", "^%s*(.-)%s*$") or ""
	local verb, rest = string.match(args, "^(%S+)%s*(.*)$")
	Tasks:Spawn(function()
		if args == "" or verb == "list" then
			show(inv)
		elseif verb == "new" then
			local branch, task = string.match(rest or "", "^(%S+)%s*(.*)$")
			if not branch then
				say(USAGE, "warn")
				return
			end
			new(inv, branch, task or "")
		elseif verb == "rm" and rest and rest ~= "" and not string.find(rest, "%s") then
			remove(inv, rest)
		elseif verb == "prune" and (rest == nil or rest == "") then
			prune(inv)
		else
			say(USAGE, "warn")
		end
	end)
end)
