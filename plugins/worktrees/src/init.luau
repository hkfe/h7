--!strict
-- worktrees: /wt starts a thread in its own git worktree, lists worktrees
-- and their threads, and removes finished worktrees.
--
--   /wt new <branch> [task]  checks out the branch (made from HEAD when new)
--                            in a worktree; with a task, starts a thread
--                            there and opens it here
--   /wt, /wt list            this repository's worktrees; enter opens a live thread
--   /wt rm <branch>          removes a clean worktree with no live thread,
--                            then its branch (git keeps an unmerged one)
--   /wt prune                clears git's records of worktrees that are gone
--
-- Worktrees go in <repo>.worktrees beside the main repository, or under the
-- `dir` setting. Slashes in the branch name become dashes in the folder name.

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Git = h7:GetService("Git")
local Agents = h7:GetService("Agents")
local Workspace = h7:GetService("Workspace")
local Settings = h7:GetService("Settings")
local Tasks = h7:GetService("Tasks")

local Paths = require("./paths")

local USAGE = "usage: /wt [list] · /wt new <branch> [task...] · /wt rm <branch> · /wt prune"

local dirSetting = Settings:String("dir")
local modelSetting = Settings:String("model")

local function say(win: Window, text: string, level: Level?)
	UI:Toast(win, text, level)
end

local function why(err: H7Error?): string
	return if err then err.message else "git failed"
end

-- The repository of the window's thread: its status, or nil after saying why.
local function repoOf(inv: Invocation): GitStatus?
	local session = inv.Session
	if not session then
		say(inv.Window, "wt: open a thread in a git repository first", "warn")
		return nil
	end
	local status = Git:Status(session):Await()
	if not status then
		say(inv.Window, "wt: this thread's folder is not in a git repository", "warn")
		return nil
	end
	return status
end

-- The live threads in worktree `path`: in its folder or below it, but not
-- in another worktree nested inside it. Workspace counts every thread H7
-- holds; a dormant or ended one is not live.
local function liveIn(path: string, trees: { Worktree }): { Session }
	local out = {}
	for _, folder in Workspace.Folders:Get() do
		if folder.Threads > 0 and Workspace:Inside(folder.Path, path) then
			local nested = false
			for _, other in trees do
				if
					other.Path ~= path
					and Workspace:Inside(other.Path, path)
					and Workspace:Inside(folder.Path, other.Path)
				then
					nested = true
				end
			end
			if not nested then
				for _, session in folder.Sessions do
					local state = session.State:Get()
					if state ~= "dormant" and state ~= "ended" then
						table.insert(out, session)
					end
				end
			end
		end
	end
	return out
end

local function new(inv: Invocation, branch: string, task: string)
	local status = repoOf(inv)
	if not status then
		return
	end
	local main = status.MainRoot or status.Root
	local path = Paths.worktree(main, branch, dirSetting:Get())
	local _, err = Git:AddWorktree(status.Root, branch, path):Await()
	if err then
		say(inv.Window, "wt: " .. why(err), "error")
		return
	end
	local message = "worktree " .. branch .. " at " .. path
	if not string.find(task, "%S") then
		say(inv.Window, message .. "\nstart a chat there with /wt new <branch> <task> next time")
		return
	end
	local model = modelSetting:Get()
	local started, failed = Agents:Start({
		Cwd = path,
		Prompt = task,
		Name = branch,
		Model = if model ~= "" then model else nil,
	}):Await()
	if not started then
		say(inv.Window, message .. "\ncould not start a thread: " .. why(failed), "error")
		return
	end
	inv.Window:OpenSession(started)
	say(inv.Window, message)
end

-- The changes cell: "●3 ↑2 ↓1", or "" when clean and in step.
local function changes(t: Worktree): string
	local parts = {}
	if t.Prunable then
		return "gone"
	end
	if t.Dirty and t.Changed then
		table.insert(parts, "●" .. t.Changed)
	end
	if t.Ahead and t.Ahead > 0 then
		table.insert(parts, "↑" .. t.Ahead)
	end
	if t.Behind and t.Behind > 0 then
		table.insert(parts, "↓" .. t.Behind)
	end
	return table.concat(parts, " ")
end

local function branchOf(t: Worktree): string
	local name = t.Branch or ("@" .. string.sub(t.Head, 1, 7))
	return if t.Main then name .. " (main)" else name
end

-- What /wt shows in each window: the worktrees, read when it opened.
local shown: { [number]: { Worktree } } = {}

local list: Openable
list = UI:Float({
	Id = "worktrees",
	Anchor = "center",
	Width = 100,
	Title = "worktrees",
	Footer = "↑↓ move · enter open thread · esc close",
	Render = function(scope: Scope, win: Window, _props: any): Rendered
		local trees = shown[win.Id] or {}
		local rows: { TableRow } = {}
		for _, t in trees do
			local live = liveIn(t.Path, trees)
			table.insert(rows, {
				Id = t.Path,
				Cells = {
					branch = branchOf(t),
					changes = changes(t),
					path = t.Path,
					thread = if #live > 0 then "live" else "-",
				},
				Dim = t.Prunable,
			})
		end
		local selected = scope:Value(if rows[1] then rows[1].Id else nil :: string?)
		return UI.Table({
			Columns = {
				{ Key = "branch", Title = "branch", Min = 16, Max = 36, Flex = true },
				{ Key = "changes", Title = "changes", Min = 8 },
				{ Key = "path", Title = "path", Min = 20, Flex = true, Drop = 1 },
				{ Key = "thread", Title = "thread", Min = 6 },
			},
			Header = true,
			Rows = rows,
			Selected = selected,
			Empty = "no worktrees",
			OnActivate = function(id: string)
				for _, t in trees do
					if t.Path == id then
						local live = liveIn(t.Path, trees)
						if #live == 0 then
							say(win, (t.Branch or t.Path) .. " has no live thread")
							return
						end
						list:Close(win)
						win:OpenSession(live[1])
						return
					end
				end
			end,
		})
	end,
})
list.Closed:Connect(function(win: Window)
	if not list:IsOpen(win):Get() then
		shown[win.Id] = nil
	end
end)

local function show(inv: Invocation)
	local status = repoOf(inv)
	if not status then
		return
	end
	local trees, err = Git:Worktrees(status.Root):Await()
	if not trees then
		say(inv.Window, "wt: " .. why(err), "error")
		return
	end
	shown[inv.Window.Id] = trees
	list:Open(inv.Window)
end

local function remove(inv: Invocation, branch: string)
	local status = repoOf(inv)
	if not status then
		return
	end
	local win = inv.Window
	local trees, err = Git:Worktrees(status.Root):Await()
	if not trees then
		say(win, "wt: " .. why(err), "error")
		return
	end
	for _, t in trees do
		if t.Branch == branch then
			if t.Main then
				say(win, "cannot remove the main worktree", "warn")
				return
			end
			if #liveIn(t.Path, trees) > 0 then
				say(win, branch .. " has a live thread: close it first", "warn")
				return
			end
			-- Git deletes the whole folder, a worktree nested in it included.
			for _, other in trees do
				if other.Path ~= t.Path and Workspace:Inside(other.Path, t.Path) then
					say(win, branch .. " holds the worktree " .. other.Path .. ": remove that first", "warn")
					return
				end
			end
			local dirty = branch .. " has uncommitted or untracked files: commit, stash or delete them first"
			if t.Dirty then
				say(win, dirty, "warn")
				return
			end
			local _, failed = Git:RemoveWorktree(status.Root, t.Path):Await()
			if failed then
				say(win, if failed.code == "h7/git_dirty" then dirty else "wt: " .. why(failed), "warn")
				return
			end
			local _, kept = Git:DeleteBranch(status.Root, branch):Await()
			if kept then
				say(win, "removed worktree, kept branch " .. branch .. ": " .. why(kept))
				return
			end
			say(win, "removed worktree and branch " .. branch)
			return
		end
	end
	say(win, "no worktree for " .. branch, "warn")
end

local function prune(inv: Invocation)
	local status = repoOf(inv)
	if not status then
		return
	end
	local _, err = Git:PruneWorktrees(status.Root):Await()
	if err then
		say(inv.Window, "wt: " .. why(err), "error")
		return
	end
	say(inv.Window, "worktree prune done")
end

Input:Command({
	Name = "wt",
	Description = "Start a thread in a git worktree, list worktrees or clean them up",
	Args = "[list | new <branch> [task] | rm <branch> | prune]",
	Run = function(inv: Invocation)
		local text = inv.Args
		local command, branch, task = string.match(text, "^(%S+)%s+(%S+)%s*(.*)$")
		-- A command's Run cannot wait: the git work is awaited in a task.
		if text == "prune" then
			Tasks:Spawn(function()
				prune(inv)
			end)
		elseif text == "" or text == "list" then
			Tasks:Spawn(function()
				show(inv)
			end)
		elseif command == "new" and branch and Paths.validBranch(branch) then
			local said = string.match(task or "", "^\"(.*)\"$") or task or ""
			Tasks:Spawn(function()
				new(inv, branch, said)
			end)
		elseif command == "rm" and branch and Paths.validBranch(branch) and task == "" then
			Tasks:Spawn(function()
				remove(inv, branch)
			end)
		else
			say(inv.Window, USAGE, "warn")
		end
	end,
})
