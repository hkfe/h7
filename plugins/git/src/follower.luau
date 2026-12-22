--!strict
-- The PR follower (off by default: `follow_pr = true` turns it on). Every
-- 2 minutes, for each idle thread in a folder that has it on, it asks gh
-- about the branch's open PR. A newly failing check, a new merge conflict
-- or a new comment becomes a context chip on the thread (with the failing
-- job's log tail) and a notification. With `auto_send = true` it also sends
-- a message, so the agent takes it up between turns. It stops following a
-- PR once it is merged or closed. What each thread has seen is kept in the
-- `followed` store.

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

local followed: Record<Follow.Seen> = Storage:GetRecord("followed")

-- Threads with a look under way, and each thread's chip, by session id.
local looking: { [string]: boolean } = {}
local chips: { [string]: Chip } = {}

local function gh(session: Session, args: { string }): RunResult?
	local result = Exec:Run({ Program = "gh", Args = args, Session = session, TimeoutMs = 30000 }):Await()
	if result and result.Code == 0 then
		return result
	end
	return nil
end

-- The failing jobs' log tails, by check key (GitHub Actions jobs only).
local function logs(session: Session, report: Follow.Report): { [string]: string }
	local out: { [string]: string } = {}
	for _, f in report.Failing do
		if f.Run and f.Job then
			local result = gh(session, { "run", "view", f.Run, "--job", f.Job, "--log-failed" })
			if result then
				out[f.Key] = Follow.tail(result.Stdout, LOG_LINES)
			end
		end
	end
	return out
end

local function tell(session: Session, report: Follow.Report)
	local body = Follow.body(report, logs(session, report))
	if #body > MAX_BODY then
		body = string.sub(body, 1, MAX_BODY) .. "\n(cut)"
	end
	local old = chips[session.Id]
	if old then
		old:Remove()
		chips[session.Id] = nil
	end
	local kind: "text" | "log" = if #report.Failing > 0 then "log" else "text"
	local chip = Prompt:Attach(session, { Title = Follow.title(report), Body = body, Kind = kind })
	if chip then
		chips[session.Id] = chip
		chip.Sent:Connect(function()
			if chips[session.Id] == chip then
				chips[session.Id] = nil
			end
		end)
		chip.Dismissed:Connect(function()
			if chips[session.Id] == chip then
				chips[session.Id] = nil
			end
		end)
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
	local seen = followed:Get(session)
	if not seen or seen.branch ~= branch then
		seen = Follow.fresh(branch)
	end
	if seen.done then
		return
	end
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
	followed:Set(session, now)
	if report then
		tell(session, report)
	end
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
