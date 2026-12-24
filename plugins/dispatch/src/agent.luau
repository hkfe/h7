--!strict
-- The local agent: a background thread in a fresh git worktree that fixes
-- the issue, pushes and watches CI. This module starts it, keeps what the
-- pull request's Debug section says about its run, fills that in as each
-- of its turns ends, and says how it went with one toast when it ends.

local Agents = h7:GetService("Agents")
local Git = h7:GetService("Git")
local Sessions = h7:GetService("Sessions")
local Prompt = require("./prompt")
local Shared = require("./shared")

local M = {}

local REVIEW_ROUNDS = 3
local CI_ROUNDS = 2
local CI_MINUTES = 60
-- The commands a run keeps.
local COMMANDS = 200

local TESTS = {
	"cargo test",
	"cargo nextest",
	"bun test",
	"npm test",
	"npm run test",
	"pnpm test",
	"yarn test",
	"pytest",
	"-m unittest",
	"go test",
	"registry.py check",
}

local function is_test(command: string): boolean
	for _, word in TESTS do
		if string.find(command, word, 1, true) then
			return true
		end
	end
	return false
end

type Command = { text: string, failed: boolean }

--- One agent's run so far, by its thread id.
type Run = {
	number: number,
	started: number,
	tools: { [string]: number },
	commands: { Command },
	tests: { Command },
	errors: { string },
	-- Tool calls under way: a command, or the tool's name.
	pending: { [string]: { command: Command?, tool: string } },
	filling: boolean,
}

local runs: { [string]: Run } = {}

local function new_run(number: number, started: number): Run
	return {
		number = number,
		started = started,
		tools = {},
		commands = {},
		tests = {},
		errors = {},
		pending = {},
		filling = false,
	}
end

--- The agent's run, also for one started before H7 restarted (its counts
--- then start from nothing).
local function run_of(session: Session): Run?
	local run = runs[session.Id]
	if run then
		return run
	end
	local record = Shared.by_session(session.Id)
	if not record then
		return nil
	end
	run = new_run(record.number, record.at)
	runs[session.Id] = run
	return run
end

-- ---------------------------------------------------------------- the clone

--- Where dispatch worktrees come from. `folder` is what Git is given: a
--- folder in $workspace (Git reaches only your threads' folders), so the
--- chat's own folder even in a linked worktree. `main` is the main
--- repository, beside which the worktrees go.
export type Clone = { folder: string, main: string }

--- The clone setting's folder when Git reaches it and it is a clone of
--- `repo`, else nil: a wrong one must not file an issue no agent can work
--- on, nor let cleanup touch another repository's worktrees.
function M.configured(repo: string): (Clone?, string?)
	local configured = Shared.maybe("clone")
	if not configured then
		return nil, nil
	end
	local status = Git:Status(configured):Await()
	if not status or not Prompt.same_repo(status.Remote, repo) then
		return nil, "dispatch's clone setting is not a clone of " .. repo .. " in your workspace"
	end
	return { folder = configured, main = status.MainRoot or status.Root }, nil
end

--- The clone to make worktrees in: the clone setting, else the chat's
--- folder when it is in a clone of the repo. Git reaches only your
--- threads' folders, so H7 can no longer clone one of its own under its
--- home: the second value says what to do instead.
function M.clone(session: Session?, repo: string): (Clone?, string?)
	if Shared.maybe("clone") then
		return M.configured(repo)
	end
	local status = if session then Git:Status(session):Await() else nil
	if session and status and Prompt.same_repo(status.Remote, repo) then
		return { folder = session.Cwd, main = status.MainRoot or status.Root }, nil
	end
	return nil, "run it in a chat inside a clone of " .. repo .. ", or set dispatch's clone setting"
end

--- Where issue n's worktree goes: beside the main repository, as /wt puts
--- its own.
function M.worktree(main: string, number: number): string
	return (string.gsub(main, "[/\\]+$", "")) .. ".worktrees/dispatch/" .. tostring(number)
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

--- Fetches, makes the worktree on dispatch/<n> from origin/<base> and
--- starts the agent there. Gives the agent's thread, or why not. When the
--- agent does not start, the worktree and branch go again: nothing would
--- ever clean them, as no pull request comes.
function M.start(record: Shared.Record, issue: Issue, clone: Clone): (Session?, string?)
	local n = record.number
	local branch = Prompt.branch(n)
	local path = M.worktree(clone.main, n)
	local fetched, err = Git:Fetch(clone.folder, "origin"):Await()
	if not fetched then
		return nil, "git fetch: " .. Shared.because(err)
	end
	local _, added = Git:AddWorktree(clone.folder, branch, path, "origin/" .. issue.base):Await()
	if added then
		return nil, "git worktree add: " .. Shared.because(added)
	end
	local session, failed = Agents:Start({
		Cwd = path,
		Prompt = Prompt.agent({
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
		Name = "dispatch #" .. n .. " " .. Prompt.one_line(issue.title, 40),
		Model = Shared.maybe("agent_model"),
		Mode = Shared.setting("agent_mode"),
	}):Await()
	if not session then
		local why = "the agent: " .. Shared.because(failed)
		local _, removed = Git:RemoveWorktree(clone.folder, path):Await()
		if removed then
			return nil, why .. "; its worktree " .. path .. " stays: " .. Shared.because(removed)
		end
		local _, deleted = Git:DeleteBranch(clone.folder, branch, true):Await()
		if deleted then
			return nil, why .. "; its branch " .. branch .. " stays: " .. Shared.because(deleted)
		end
		return nil, why
	end
	runs[session.Id] = new_run(n, Shared.now())
	return session, nil
end

-- ---------------------------------------------------------------- the run

function M.called(session: Session, call: ToolCall)
	local run = run_of(session)
	if not run then
		return
	end
	run.tools[call.Name] = (run.tools[call.Name] or 0) + 1
	if call.Kind == "run" and #run.commands < COMMANDS then
		local input = if type(call.Input) == "table" then call.Input else {}
		local text = if type(input.command) == "string" then input.command else call.Target
		local command: Command = { text = Prompt.one_line(Shared.redact(text), 200), failed = false }
		table.insert(run.commands, command)
		if is_test(command.text) then
			table.insert(run.tests, command)
		end
		run.pending[call.Id] = { command = command, tool = call.Name }
	else
		run.pending[call.Id] = { tool = call.Name }
	end
end

function M.finished(session: Session, call: ToolCall, result: ToolResult)
	local run = run_of(session)
	if not run then
		return
	end
	local entry = run.pending[call.Id]
	run.pending[call.Id] = nil
	if not result.IsError then
		return
	end
	if entry and entry.command then
		entry.command.failed = true
	end
	if #run.errors < COMMANDS then
		local what = if entry then entry.tool else call.Name
		table.insert(run.errors, what .. ": " .. Prompt.one_line(Shared.redact(result.Output), 200))
	end
end

function M.notice(session: Session, notice: SessionNotice)
	local run = run_of(session)
	if run and notice.Level ~= "info" and #run.errors < COMMANDS then
		table.insert(run.errors, "notice: " .. Prompt.one_line(Shared.redact(notice.Text), 200))
	end
end

-- Fills the run so far into the pull request of issue `run.number`; one
-- fill at a time. With no pull request yet (the agent stopped before
-- opening it), the next turn's end tries again.
local function fill(run: Run, session: Session, turn: TurnResult)
	if run.filling then
		return
	end
	run.filling = true
	local about = h7:About()
	local repo = Shared.repo()
	local info: { [string]: any } = {
		version = about.Version,
		os = about.Os,
		arch = about.Arch,
		branch = Prompt.branch(run.number),
		model = session.Model:Get(),
		mode = session.Mode:Get(),
		effort = session.Effort:Get(),
		thread = session.ChatId:Get() or session.Id,
		started = run.started // 1000,
		ended = turn.AtMs // 1000,
		usage = {
			input_tokens = turn.InputTokens,
			output_tokens = turn.OutputTokens,
			cache_read_input_tokens = turn.CacheReadTokens,
			cache_creation_input_tokens = turn.CacheCreationTokens,
		},
		cost_usd = turn.CostUsd,
		tools = run.tools,
		commands = run.commands,
		tests = run.tests,
		errors = run.errors,
	}
	local status = Git:Status(session):Await()
	info.head = if status then string.sub(status.Head, 1, 7) else "?"
	local found =
		Shared.dispatch_prs(repo, info.branch, "number,baseRefName", " | .[0] | \"\\(.number) \\(.baseRefName)\"")
	local number, base = string.match(Shared.out(found) or "", "^(%d+) (%S+)")
	if not number then
		run.filling = false
		return
	end
	info.base = base
	local viewed = Shared.gh({ "pr", "view", number :: string, "--repo", repo, "--json", "body", "--jq", ".body" })
	if not Shared.ok(viewed) then
		run.filling = false
		return
	end
	-- The base cross-check of the reporter's checkout, from the issue.
	local filed =
		Shared.gh({ "issue", "view", tostring(run.number), "--repo", repo, "--json", "body", "--jq", ".body" })
	local line = string.match("\n" .. (Shared.out(filed) or ""), "\n%- Base: ([^\n]+)")
	info.base_check = if line then Shared.scrub((string.gsub(line, "%s+$", ""))) else nil
	local body = Prompt.with_run((viewed.result :: RunResult).Stdout, Prompt.run(info))
	Shared.gh({ "pr", "edit", number :: string, "--repo", repo, "--body-file", "-" }, { input = body })
	run.filling = false
end

-- Dispatches being finished, so a late BackgroundEnded and a settle do not
-- both toast.
local finishing: { [number]: boolean } = {}

-- Marks running dispatch `record` done with its pull request, or failed
-- (`text` is the backend's reason, if any), with one toast. A pull
-- request that cannot be checked leaves it running when `settling` or the
-- backend gave no reason.
local function finish(record: Shared.Record, text: string?, settling: boolean)
	if record.state ~= "running" or finishing[record.number] then
		return
	end
	finishing[record.number] = true
	local found = Shared.dispatch_prs(record.repo, Prompt.branch(record.number), "url", " | .[0].url // \"\"")
	finishing[record.number] = nil
	-- Read again: it may have changed while gh ran.
	local now = Shared.record(record.number)
	if not now or now.state ~= "running" then
		return
	end
	record = now
	local url = string.match(Shared.out(found) or "", "https://%S+")
	if url then
		record.state = "done"
		record.pr = url
		Shared.save(record)
		Shared.toast(record.origin, "Dispatch #" .. record.number .. " done: " .. url)
		return
	elseif not Shared.ok(found) and (settling or not text or text == "") then
		-- The next settle looks again: the agent may have opened one.
		return
	end
	local reason = if text and text ~= ""
		then Prompt.one_line(text, 120)
		elseif not Shared.ok(found) then "could not check its pull request: " .. Shared.why(found)
		else "no pull request was opened"
	record.state = "failed"
	local said = Shared.scrub(reason)
	record.error = said
	Shared.save(record)
	Shared.toast(record.origin, "Dispatch #" .. record.number .. " failed: " .. said, "error")
end

--- The agent's thread ended a turn, or its process: fill the pull request,
--- or say how it went.
function M.ended(session: Session, ending: BackgroundEnd)
	local run = run_of(session)
	if not run then
		return
	end
	if ending.Reason == "turn_ended" then
		-- Every turn's end: a later one (the user says "continue") adds to it.
		fill(run, session, (ending :: any).Turn)
		return
	elseif ending.Reason ~= "ended" then
		return
	end
	local text: string? = (ending :: any).Text
	if text and text ~= "" and #run.errors < COMMANDS then
		table.insert(run.errors, "ended: " .. Prompt.one_line(Shared.redact(text), 200))
	end
	local record = Shared.record(run.number)
	if record then
		finish(record, text, false)
	end
end

--- Dispatches still marked running whose agent's thread is gone, ended or
--- dormant: H7 was off or reloaded when it ended, so no BackgroundEnded
--- came. Each is finished now, as its pull request says; one whose pull
--- request cannot be checked stays running for the next try.
function M.settle()
	for _, record in Shared.records() do
		if record.state == "running" then
			local session = if record.session then Sessions:Get(record.session) else nil
			local state = if session then session.State:Get() else nil
			if not session or state == "ended" or state == "dormant" then
				finish(record, nil, true)
			end
		end
	end
end

--- Forgets the run of a thread that went away.
function M.forget(session: Session)
	runs[session.Id] = nil
end

return M
