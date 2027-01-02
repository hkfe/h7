--!strict
-- The local agent: a thread in a fresh git worktree that fixes the issue,
-- pushes and watches CI. This module starts it, reads its log as each of
-- its turns ends, fills its run into the pull request's Debug section,
-- and says how it went with one note once the pull request is there or
-- the thread is closed without one.

local Git = h7:GetService("Git")
local Files = h7:GetService("Files")
local Threads = h7:GetService("Threads")
local Thread = h7:GetService("Thread")
local Gather = require("./gather")
local Log = require("./log")
local Prompt = require("./prompt")
local Run = require("./run")
local Shared = require("./shared")

local M = {}

local REVIEW_ROUNDS = 3
local CI_ROUNDS = 2
local CI_MINUTES = 60

-- The run of each agent thread so far, and where its log was read to.
local runs: { [string]: { run: Run.Run, cursor: Log.Cursor? } } = {}

-- ---------------------------------------------------------------- the clone

--- Where dispatch worktrees come from. `folder` is what Git is given (a
--- folder in your workspace); `main` is the main worktree, inside which
--- dispatch's worktrees go.
export type Clone = { folder: string, main: string }

-- The clone `folder` is in, when it is a clone of `repo`; else nil and,
-- when H7 would not run git there, why.
local function clone_at(folder: string, repo: string): (Clone?, string?)
	local ran = Shared.git(folder, { "remote", "get-url", "origin" })
	if ran.err then
		local e: any = ran.err
		local next = if type(e) == "table" and type(e.next) == "string" and e.next ~= "" then " (" .. e.next .. ")" else ""
		return nil, "H7 could not run git in " .. Shared.scrub(folder) .. ": " .. Shared.because(e) .. next
	end
	if not Prompt.same_repo(Shared.out(ran), repo) then
		return nil, nil
	end
	local trees, err = Git:Worktrees(folder):Await()
	if err then
		return nil, "H7 could not read the worktrees of " .. Shared.scrub(folder) .. ": " .. Shared.because(err)
	end
	if not trees or #trees == 0 then
		return nil, nil
	end
	-- gh runs there too, from now on.
	Shared.folder = Shared.folder or folder
	-- git lists the main worktree first.
	return { folder = folder, main = trees[1].Path }, nil
end

--- The clone `folder` is in, when it is a clone of `repo`.
function M.at(folder: string, repo: string): Clone?
	return (clone_at(folder, repo))
end

--- The clone setting's folder when it is a clone of `repo`, else nil: a
--- wrong one must not file an issue no agent can work on, nor let cleanup
--- touch another repository's worktrees.
function M.configured(repo: string): (Clone?, string?)
	local configured = Shared.maybe("clone")
	if not configured then
		return nil, nil
	end
	local clone, why = clone_at(configured, repo)
	if not clone then
		return nil, why or ("dispatch's clone setting is not a clone of " .. repo)
	end
	return clone, nil
end

--- The clone to make worktrees in: the clone setting, else the folder of
--- the thread the command ran in, when it is in a clone of the repo.
function M.clone(thread: string?, repo: string): (Clone?, string?)
	if Shared.maybe("clone") then
		return M.configured(repo)
	end
	local folder = if thread then Log.created(thread).cwd else ""
	local clone, why = nil, nil
	if folder ~= "" then
		clone, why = clone_at(folder, repo)
	end
	if clone then
		return clone, nil
	end
	if why then
		return nil, why
	end
	return nil, "run it in a thread inside a clone of " .. repo .. ", or set dispatch's clone setting"
end

--- Where issue n's worktree goes: inside the main worktree, in
--- .worktrees/, as /wt puts its own.
function M.worktree(main: string, number: number): string
	return (string.gsub(main, "[/\\]+$", "")) .. "/.worktrees/dispatch-" .. tostring(number)
end

-- .worktrees/.gitignore with "*": git status leaves .worktrees/ out.
local function ignore(main: string)
	local path = (string.gsub(main, "[/\\]+$", "")) .. "/.worktrees/.gitignore"
	local found = Files:Exists(path):Await()
	if found and found.Exists then
		return
	end
	local _, err = Files:Write(path, buffer.fromstring("*\n"), true):Await()
	if err then
		print("dispatch: could not write " .. path .. ": " .. tostring(err.message))
	end
end

-- ---------------------------------------------------------------- start

export type Issue = {
	repo: string,
	title: string,
	kind: string,
	body: string,
	base: string,
	check: string?,
}

-- Takes the worktree and branch away again: nothing would ever clean
-- them, as no pull request comes. Says what stays.
local function undo(clone: Clone, path: string, branch: string, why: string): string
	local _, removed = Git:RemoveWorktree(clone.folder, path):Await()
	if removed then
		return why .. "; its worktree " .. path .. " stays: " .. Shared.because(removed)
	end
	local _, deleted = Git:DeleteBranch(clone.folder, branch, true):Await()
	if deleted then
		return why .. "; its branch " .. branch .. " stays: " .. Shared.because(deleted)
	end
	return why
end

--- Fetches, makes the worktree on dispatch/<n> from origin/<base> and
--- starts the agent there: a new thread given its instructions. Gives the
--- agent's thread and a note (its permission mode could not be set), or
--- nil and why not.
function M.start(record: Shared.Record, issue: Issue, clone: Clone, origin: string?): (string?, string?)
	local n = record.number
	local branch = Prompt.branch(n)
	local path = M.worktree(clone.main, n)
	local _, err = Git:Fetch(clone.folder, "origin"):Await()
	if err then
		return nil, "git fetch: " .. Shared.because(err)
	end
	ignore(clone.main)
	local _, added = Git:AddWorktree(clone.folder, branch, path, "origin/" .. issue.base):Await()
	if added then
		return nil, "git worktree add: " .. Shared.because(added)
	end
	local from = if origin then Log.created(origin) else nil
	local backend = if from and from.backend ~= "" then from.backend else "claude"
	local model = Shared.maybe("agent_model") or (if from then from.model else nil)
	local title = "dispatch #" .. n .. " " .. Prompt.one_line(issue.title, 40)
	local thread, failed = Threads:Create(title, backend, model, path):Await()
	if failed or not thread then
		return nil, undo(clone, path, branch, "the agent: " .. Shared.because(failed))
	end
	local agent = Thread:At(thread)
	-- Unattended unless the setting says otherwise. A mode H7 cannot set
	-- yet leaves the agent asking at each approval: said, not fatal.
	local note: string? = nil
	local mode = Shared.setting("agent_mode")
	if mode and mode ~= "default" then
		local _, unset = agent:SetMode(mode):Await()
		if unset then
			note = "the agent asks before acting: its mode was not set (" .. Shared.because(unset) .. ")"
		end
	end
	local _, unsent = agent
		:Send(
			Prompt.agent({
				repo = issue.repo,
				number = n,
				branch = branch,
				base = issue.base,
				check = issue.check,
				title = Prompt.pr_title(n, issue.kind, issue.title),
				rounds = REVIEW_ROUNDS,
				ci_rounds = CI_ROUNDS,
				ci_minutes = CI_MINUTES,
			}),
			{}
		)
		:Await()
	if unsent then
		local why = "the agent did not take its instructions: " .. Shared.because(unsent)
		agent:Close("dispatch could not give it its instructions"):Await()
		return nil, undo(clone, path, branch, why)
	end
	runs[thread] = { run = Run.new(n, Shared.now()), cursor = nil }
	return thread, note
end

-- ---------------------------------------------------------------- the run

-- The agent's run, also for one started before H7 restarted (read again
-- from its log).
-- The kept running dispatches' agent threads, read once at the first end.
local loaded = false

local function run_of(thread: string): { run: Run.Run, cursor: Log.Cursor? }?
	if not loaded then
		loaded = true
		for _, record in Shared.records() do
			if record.state == "running" and record.session and not runs[record.session] then
				runs[record.session] = { run = Run.new(record.number, record.at), cursor = nil }
			end
		end
	end
	return runs[thread]
end

-- Fills the run so far into the pull request of the dispatch; gives its
-- URL when there is one.
local function fill(thread: string, run: Run.Run): string?
	local repo = Shared.repo()
	local branch = Prompt.branch(run.number)
	local folder = Log.created(thread).cwd
	local at: Shared.RunOpts = { cwd = if folder ~= "" then folder else nil }
	local found = Shared.dispatch_prs(
		repo,
		branch,
		"number,baseRefName,url",
		" | .[0] | \"\\(.number) \\(.baseRefName) \\(.url)\"",
		at.cwd
	)
	local number, base, url = string.match(Shared.out(found) or "", "^(%d+) (%S+) (%S+)")
	if not number then
		return nil
	end
	local viewed = Shared.gh({ "pr", "view", number :: string, "--repo", repo, "--json", "body", "--jq", ".body" }, at)
	if not Shared.ok(viewed) then
		return url
	end
	local about = Gather.about()
	local head = if folder ~= "" then Shared.out(Shared.git(folder, { "rev-parse", "HEAD" })) else nil
	-- The base cross-check of the reporter's checkout, from the issue.
	local filed =
		Shared.gh({ "issue", "view", tostring(run.number), "--repo", repo, "--json", "body", "--jq", ".body" }, at)
	local line = string.match("\n" .. (Shared.out(filed) or ""), "\n%- Base: ([^\n]+)")
	local info = Run.info(run, {
		version = about.version,
		os = about.os,
		arch = about.arch,
		head = if head then string.sub(head, 1, 7) else "?",
		base = base,
		base_check = if line then Shared.scrub((string.gsub(line, "%s+$", ""))) else nil,
		model = Log.created(thread).model,
		mode = Shared.setting("agent_mode"),
		thread = thread,
		ended = Shared.now() // 1000,
	})
	local body = Prompt.with_run((viewed.result :: Shared.Result).Stdout, Prompt.run(info))
	Shared.gh({ "pr", "edit", number :: string, "--repo", repo, "--body-file", "-" }, { input = body, cwd = at.cwd })
	return url
end

-- Dispatches being finished, so two ends do not both say so.
local finishing: { [number]: boolean } = {}

-- Marks running dispatch `record` done with its pull request `url`, or
-- failed with `reason`, with one note.
local function finish(number: number, url: string?, reason: string?)
	if finishing[number] then
		return
	end
	local record = Shared.record(number)
	if not record or record.state ~= "running" then
		return
	end
	finishing[number] = true
	if url then
		record.state = "done"
		record.pr = url
		Shared.save(record)
		Shared.note("Dispatch #" .. number .. " done: " .. url, "ok", "dispatch-" .. number)
	elseif reason then
		record.state = "failed"
		record.error = Shared.scrub(reason)
		Shared.save(record)
		Shared.note("Dispatch #" .. number .. " failed: " .. (record.error :: string), "error", "dispatch-" .. number)
	end
	finishing[number] = nil
end

-- Agent threads being read, so one read runs at a time per thread.
local reading: { [string]: boolean } = {}

--- An entry was added to `thread`'s log: at a turn's end, read the agent's
--- new entries, fill its pull request, and once there is one, say so; a
--- closed agent thread without one failed.
function M.appended(thread: string, kind: string)
	if kind ~= "thread.turn_ended" and kind ~= "thread.closed" then
		return
	end
	local state = run_of(thread)
	if not state or reading[thread] then
		return
	end
	reading[thread] = true
	local ok, why = pcall(function()
		local cursor = Log.read(thread, state.cursor, function(entry)
			Run.apply(state.run, entry, Shared.redact)
		end)
		if cursor then
			state.cursor = cursor
		end
		local url = fill(thread, state.run)
		finish(
			state.run.number,
			url,
			if kind == "thread.closed" then "the agent's thread was closed before a pull request was opened" else nil
		)
	end)
	reading[thread] = nil
	if not ok then
		print("dispatch: reading the agent of " .. thread .. " failed: " .. tostring(why))
	end
	if kind == "thread.closed" then
		runs[thread] = nil
		Log.forget(thread)
	end
end

--- Dispatches still marked running whose pull request is there now (H7
--- was off or reloaded when the agent opened it): each is done now.
function M.settle()
	for _, record in Shared.records() do
		if record.state == "running" then
			local found = Shared.dispatch_prs(
				record.repo,
				Prompt.branch(record.number),
				"url",
				" | .[0].url // \"\"",
				record.folder
			)
			local url = string.match(Shared.out(found) or "", "https://%S+")
			if url then
				finish(record.number, url, nil)
			end
		end
	end
end

return M
