--!strict
-- The PR follower (off by default: `follow_pr = true` turns it on). Every
-- 2 minutes, for each thread, it asks gh about the open PR of the branch
-- in the thread's folder. A newly failing check, a new merge conflict or a
-- new comment becomes a context chip on the thread (with the failing job's
-- log tail) and a notification. With `auto_send = true` it also sends a
-- message, so the agent takes it up. It stops following a PR once it is
-- merged or closed, and looks again now and then in case it is reopened or
-- a new PR is opened from the branch. What each thread has seen is kept in
-- the plugin's store.
--
-- A thread has at most one chip from it. A report that comes while the
-- last one is still unsent goes on the same chip with what the last one
-- said that still holds: a new comment never drops a failing check.
--
-- The follower talks to H7 through `Deps`, so the specs drive it with
-- fakes. A call H7 refuses or does not serve yet is logged once and the
-- follower goes on: no chip still notifies, no notification still chips.

local Follow = require("./follow")

local M = {}

--- How often it looks.
M.EVERY_MS = 120000

-- Lines of a failing job's log on the chip.
local LOG_LINES = 40
-- The longest chip body.
local MAX_BODY = 60000

--- What the follower needs from H7. Each call answers its value, or nil
--- and why it failed.
export type Deps = {
	--- Runs gh in folder: its output, nil when gh exits non-zero (no PR
	--- for the branch, say), or nil and why H7 would not run it.
	gh: (folder: string, args: { string }) -> (string?, string?),
	--- Puts a chip on the thread: its id.
	attach: (thread: string, title: string, kind: string, body: string) -> (string?, string?),
	--- Takes a chip off: true when it was still there (not sent).
	remove: (thread: string, id: string) -> (boolean?, string?),
	--- Sends a message on the thread.
	send: (thread: string, text: string) -> string?,
	--- Shows a notification.
	notify: (title: string, body: string, tag: string) -> string?,
	--- The thread's stored text, and storing it.
	load: (thread: string) -> string?,
	save: (thread: string, text: string) -> (),
	autoSend: () -> boolean,
	log: (text: string) -> (),
}

-- An unsent chip: its id, what it reports, and the log tails it holds by
-- check key.
type Held = { Id: string, Report: Follow.Report, Logs: { [string]: string } }

export type Follower = {
	--- One look at the PR of the branch in the thread's folder.
	look: (thread: string, folder: string) -> (),
	--- Forgets a closed thread.
	forget: (thread: string) -> (),
}

function M.new(deps: Deps): Follower
	-- Each thread's unsent chip, and the polls a thread done with its PR
	-- has skipped, by thread.
	local chips: { [string]: Held } = {}
	local skipped: { [string]: number } = {}
	local seenOf: { [string]: Follow.Seen } = {}
	-- What failed, so the log has each failure once.
	local failed: { [string]: boolean } = {}

	local function once(what: string, why: string)
		local key = what .. ": " .. why
		if not failed[key] then
			failed[key] = true
			deps.log("git: " .. key)
		end
	end

	-- The failing jobs' log tails, by check key (GitHub Actions jobs only).
	-- The ones in `have` are not read again.
	local function logs(folder: string, report: Follow.Report, have: { [string]: string }): { [string]: string }
		local out: { [string]: string } = {}
		for _, f in report.Failing do
			if have[f.Key] then
				out[f.Key] = have[f.Key]
			elseif f.Run and f.Job then
				local text = deps.gh(folder, { "run", "view", f.Run, "--job", f.Job, "--log-failed" })
				if text then
					out[f.Key] = Follow.tail(text, LOG_LINES)
				end
			end
		end
		return out
	end

	-- Tells the thread; true when a chip or a notification went out.
	local function tell(thread: string, folder: string, report: Follow.Report, now: Follow.Seen): boolean
		-- The last chip is still unsent: the new one takes its place and
		-- says what it said too.
		local old = chips[thread]
		local tails: { [string]: string } = {}
		if old then
			chips[thread] = nil
			local removed, why = deps.remove(thread, old.Id)
			if why then
				once("removing a chip", why)
			elseif removed then
				report = Follow.merge(old.Report, report, now)
				tails = old.Logs
			end
		end
		tails = logs(folder, report, tails)
		local body = Follow.cut(Follow.body(report, tails), MAX_BODY)
		local kind = if #report.Failing > 0 then "log" else "text"
		local id, why = deps.attach(thread, Follow.title(report), kind, body)
		if id then
			chips[thread] = { Id = id, Report = report, Logs = tails }
		elseif why then
			once("adding a chip", why)
		end
		local unshown = deps.notify("PR #" .. report.Pr, Follow.summary(report), "git-pr-" .. thread)
		if unshown then
			once("notifying", unshown)
		end
		if id and deps.autoSend() then
			local unsent = deps.send(
				thread,
				"PR #" .. report.Pr .. ": " .. Follow.summary(report) .. ". The details are attached."
			)
			if unsent then
				once("sending", unsent)
			end
		end
		return id ~= nil or unshown == nil
	end

	local function seenFor(thread: string): Follow.Seen?
		local seen = seenOf[thread]
		if seen == nil then
			local text = deps.load(thread)
			seen = if text then Follow.decode(text) else nil
			if seen then
				seenOf[thread] = seen
			end
		end
		return seen
	end

	local function look(thread: string, folder: string)
		local was = seenFor(thread)
		if was and was.done then
			-- Merged or closed: look now and then, in case it is reopened
			-- or a new PR is opened from the branch.
			local n = (skipped[thread] or 0) + 1
			if n < Follow.DONE_EVERY then
				skipped[thread] = n
				return
			end
		end
		skipped[thread] = nil
		local text, why = deps.gh(folder, { "pr", "view", "--json", Follow.FIELDS, "--jq", Follow.JQ })
		if why then
			once("gh", why)
			return
		end
		-- No PR for this branch (yet), or gh is not signed in.
		local pr = if text then Follow.parse(text) else nil
		if not pr then
			return
		end
		local branch = if type(pr.headRefName) == "string" then pr.headRefName else ""
		local seen = if was and was.branch == branch then was else Follow.fresh(branch)
		local report, now = Follow.check(pr, seen)
		-- Seen only once it is told: a look that tells nobody tells it again.
		if report and not tell(thread, folder, report, now) then
			return
		end
		seenOf[thread] = now
		deps.save(thread, Follow.encode(now))
	end

	local function forget(thread: string)
		chips[thread] = nil
		skipped[thread] = nil
		seenOf[thread] = nil
	end

	return { look = look, forget = forget }
end

return M
