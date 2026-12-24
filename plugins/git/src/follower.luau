--!strict
-- The PR follower (off by default: `follow_pr = true` turns it on). Every
-- 2 minutes, for each idle thread in a folder that has it on, it asks gh
-- about the branch's open PR. A newly failing check, a new merge conflict
-- or a new comment becomes a context chip on the thread (with the failing
-- job's log tail) and a notification. With `auto_send = true` it also sends
-- a message, so the agent takes it up between turns. It stops following a
-- PR once it is merged or closed, and looks again now and then in case it
-- is reopened or a new PR is opened from the branch. What each thread has
-- seen is kept in the `followed` store.
--
-- A thread has at most one chip from it. A report that comes while the
-- last one is still unsent goes on the same chip with what the last one
-- said that still holds: a new comment never drops a failing check.

local Sessions = h7:GetService("Sessions")
local Settings = h7:GetService("Settings")
local Git = h7:GetService("Git")
local Exec = h7:GetService("Exec")
local Prompt = h7:GetService("Prompt")
local Notify = h7:GetService("Notify")
local Storage = h7:GetService("Storage")
local Tasks = h7:GetService("Tasks")
local Follow = require("./follow")

local M = {}

--- How often it looks.
M.EVERY_MS = 120000

-- Lines of a failing job's log on the chip.
local LOG_LINES = 40
-- The longest chip body (Prompt takes 64 KiB).
local MAX_BODY = 60000

local followed: Record<Follow.Seen> = Storage:GetRecord<<Follow.Seen>>("followed")

-- An unsent chip: what it reports, and the log tails it holds by check key.
type Held = { Chip: Chip, Report: Follow.Report, Logs: { [string]: string } }

-- Threads with a look under way, each thread's unsent chip, and the polls
-- a thread done with its PR has skipped, by session id.
local looking: { [string]: boolean } = {}
local chips: { [string]: Held } = {}
local skipped: { [string]: number } = {}

local function gh(session: Session, args: { string }): RunResult?
	local result = Exec:Run({ Program = "gh", Args = args, Session = session, TimeoutMs = 30000 }):Await()
	if result and result.Code == 0 then
		return result
	end
	return nil
end

-- The failing jobs' log tails, by check key (GitHub Actions jobs only).
-- The ones in `have` are not read again.
local function logs(session: Session, report: Follow.Report, have: { [string]: string }): { [string]: string }
	local out: { [string]: string } = {}
	for _, f in report.Failing do
		if have[f.Key] then
			out[f.Key] = have[f.Key]
		elseif f.Run and f.Job then
			local result = gh(session, { "run", "view", f.Run, "--job", f.Job, "--log-failed" })
			if result then
				out[f.Key] = Follow.tail(result.Stdout, LOG_LINES)
			end
		end
	end
	return out
end

local function tell(session: Session, report: Follow.Report, now: Follow.Seen)
	-- The last chip is still unsent: this one says what it said too.
	local old = chips[session.Id]
	if old then
		report = Follow.merge(old.Report, report, now)
	end
	local tails = logs(session, report, if old then old.Logs else {})
	local body = Follow.cut(Follow.body(report, tails), MAX_BODY)
	local kind: "text" | "log" = if #report.Failing > 0 then "log" else "text"
	local chip = Prompt:Attach(session, { Title = Follow.title(report), Body = body, Kind = kind })
	-- The new chip takes the old one's place (kept if it could not attach).
	if old and chip then
		old.Chip:Remove()
		if chips[session.Id] == old then
			chips[session.Id] = nil
		end
	end
	if chip then
		local held: Held = { Chip = chip, Report = report, Logs = tails }
		chips[session.Id] = held
		local function gone()
			if chips[session.Id] == held then
				chips[session.Id] = nil
			end
		end
		chip.Sent:Connect(gone)
		chip.Dismissed:Connect(gone)
	end
	Notify:Send({
		Title = "PR #" .. report.Pr,
		Body = Follow.summary(report),
		Tag = "git-pr-" .. session.Id,
		Session = session,
	})
	if chip and Settings:For(session):Bool("auto_send"):Get() then
		session:Send("PR #" .. report.Pr .. ": " .. Follow.summary(report) .. ". The details are attached.")
	end
end

-- One look at the thread's PR.
local function look(session: Session)
	local status = Git:Status(session.Cwd):Await()
	local branch = status and status.Branch
	if not branch then
		return
	end
	local was = followed:Get(session)
	local seen: Follow.Seen = if was and was.branch == branch then was else Follow.fresh(branch)
	if seen.done then
		-- Merged or closed: look now and then, in case it is reopened or
		-- a new PR is opened from the branch.
		local n = (skipped[session.Id] or 0) + 1
		if n < Follow.DONE_EVERY then
			skipped[session.Id] = n
			return
		end
	end
	skipped[session.Id] = nil
	local result = gh(session, { "pr", "view", "--json", Follow.FIELDS, "--jq", Follow.JQ })
	if not result then
		-- No PR for this branch (yet), or gh is not set up.
		return
	end
	local pr = Follow.parse(result.Stdout)
	if not pr then
		return
	end
	local report, now = Follow.check(pr, seen)
	-- Seen only once it is told: a look that fails tells it again.
	if report then
		tell(session, report, now)
	end
	followed:Set(session, now)
end

--- Looks at every idle thread that has the follower on.
function M.poll()
	for _, session in Sessions.All:Get() do
		if looking[session.Id] or session.State:Get() ~= "idle" then
			continue
		end
		if not Settings:For(session):Bool("follow_pr"):Get() then
			continue
		end
		looking[session.Id] = true
		Tasks:Spawn(function()
			-- A look that fails (gh's output changed, say) is tried again
			-- at the next poll.
			pcall(look, session)
			looking[session.Id] = nil
		end)
	end
end

function M.start()
	Tasks:Every(M.EVERY_MS, M.poll)
end

return M
