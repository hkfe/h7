--!strict
-- What the PR follower reports (pure): it reads `gh pr view --json` and what
-- this thread has seen, and says what is new.
--
-- - A failing check is new until this thread has seen it fail: a check that
--   is fixed and fails again later (a new run) is new again.
-- - A merge conflict is new when the PR starts to have one.
-- - A comment or review is new when its id was not there before. The
--   comments a PR already has when the follower first sees it are not
--   reported; its failing checks and conflicts are.
-- - A PR that is merged or closed is done: the thread stops following it.

local M = {}

--- What a thread has seen of its branch's PR (the `followed` store).
export type Seen = {
	branch: string,
	pr: number,
	done: boolean,
	checks: { string },
	comments: { string },
	conflict: boolean,
}

export type Failing = {
	Name: string,
	--- The check's identity: its name and the run it is from.
	Key: string,
	Url: string?,
	--- A GitHub Actions job: its run and job ids, for the log.
	Run: string?,
	Job: string?,
}

export type Comment = { Author: string, Body: string }

export type Report = {
	Pr: number,
	Url: string,
	Failing: { Failing },
	Conflict: boolean,
	Comments: { Comment },
}

--- Once a PR is merged or closed, the follower looks once in this many
--- polls (every 30 minutes), in case it is reopened or a new PR is opened
--- from the branch.
M.DONE_EVERY = 15

-- The comment ids kept per thread, newest last.
local KEPT_COMMENTS = 200

-- A check run's conclusions that mean it failed (CANCELLED and SKIPPED do not).
local FAILED = { FAILURE = true, TIMED_OUT = true, ACTION_REQUIRED = true, STARTUP_FAILURE = true }
-- A commit status's failed states.
local FAILED_STATUS = { FAILURE = true, ERROR = true }

--- Nothing seen yet on `branch`.
function M.fresh(branch: string): Seen
	return { branch = branch, pr = 0, done = false, checks = {}, comments = {}, conflict = false }
end

--- The failing checks of a PR's statusCheckRollup.
function M.failing(rollup: any): { Failing }
	local out: { Failing } = {}
	if type(rollup) ~= "table" then
		return out
	end
	for _, c in rollup do
		if type(c) ~= "table" then
			continue
		end
		local name, url
		if c.__typename == "StatusContext" then
			if FAILED_STATUS[c.state] then
				name, url = c.context, c.targetUrl
			end
		elseif c.status == "COMPLETED" and FAILED[c.conclusion] then
			name, url = c.name, c.detailsUrl
		end
		if type(name) == "string" then
			url = if type(url) == "string" and url ~= "" then url else nil
			local run, job = string.match(url or "", "/actions/runs/(%d+)/job/(%d+)")
			table.insert(out, { Name = name, Key = name .. " " .. (url or ""), Url = url, Run = run, Job = job })
		end
	end
	return out
end

-- Comments and reviews with something to say, as { id, author, body }.
local function comments(pr: any): { { id: string, author: string, body: string } }
	local out = {}
	for _, list in { pr.comments, pr.reviews } do
		if type(list) ~= "table" then
			continue
		end
		for _, c in list do
			if type(c) == "table" and c.id ~= nil and type(c.body) == "string" and string.find(c.body, "%S") then
				local author = if type(c.author) == "table" and type(c.author.login) == "string"
					then c.author.login
					else "someone"
				table.insert(out, { id = tostring(c.id), author = author, body = c.body })
			end
		end
	end
	return out
end

--- The fields `gh pr view --json` reads, and the jq program that prints
--- them as tab-separated lines (gh runs jq itself): `pr`, then a `check`
--- per check and a `comment` per comment or review. @tsv writes a tab,
--- line break, carriage return or backslash in a field as \t, \n, \r, \\.
M.FIELDS = "number,state,url,mergeable,headRefName,statusCheckRollup,comments,reviews"
M.JQ = table.concat({
	"([\"pr\", (.number | tostring), (.state // \"\"), (.mergeable // \"\"), (.url // \"\"),",
	" (.headRefName // \"\")] | @tsv),",
	"(.statusCheckRollup[]? | [\"check\", (.__typename // \"\"), (.name // .context // \"\"), (.status // \"\"),",
	" (.conclusion // .state // \"\"), (.detailsUrl // .targetUrl // \"\")] | @tsv),",
	"((.comments[]?, .reviews[]?) | [\"comment\", (.id | tostring), (.author.login // \"\"), (.body // \"\")] | @tsv)",
})

local UNTAB = { t = "\t", n = "\n", r = "\r", ["\\"] = "\\" }

local function field(text: string): string
	return (string.gsub(text, "\\(.)", function(c: string): string
		return UNTAB[c] or ("\\" .. c)
	end))
end

--- What M.JQ printed, as the PR (the shape of `gh pr view --json`); nil
--- when it is not that.
function M.parse(text: string): any?
	local pr: any = nil
	for line in string.gmatch((string.gsub(text, "\r\n", "\n")), "[^\n]+") do
		local f = string.split(line, "\t")
		for i, v in f do
			f[i] = field(v)
		end
		if f[1] == "pr" then
			pr = {
				number = tonumber(f[2]),
				state = f[3],
				mergeable = f[4],
				url = f[5],
				headRefName = f[6] or "",
				statusCheckRollup = {},
				comments = {},
			}
		elseif pr and f[1] == "check" then
			local check: { [string]: any } = { __typename = f[2], name = f[3], status = f[4] }
			if f[2] == "StatusContext" then
				check.context, check.state, check.targetUrl = f[3], f[5], f[6]
			else
				check.conclusion, check.detailsUrl = f[5], f[6]
			end
			table.insert(pr.statusCheckRollup, check)
		elseif pr and f[1] == "comment" then
			table.insert(pr.comments, { id = f[2], author = { login = f[3] }, body = f[4] or "" })
		end
	end
	if pr == nil or pr.number == nil then
		return nil
	end
	return pr
end

local ESCAPE = { ["\t"] = "\\t", ["\n"] = "\\n", ["\r"] = "\\r", ["\\"] = "\\\\" }

local function escape(text: string): string
	return (string.gsub(text, "[\t\n\r\\]", ESCAPE))
end

--- What a thread has seen, as the text the follower stores: a line per
--- field, the same escapes as M.JQ's.
function M.encode(seen: Seen): string
	local out = {
		"branch\t" .. escape(seen.branch),
		"pr\t" .. seen.pr,
		"done\t" .. (if seen.done then "1" else "0"),
		"conflict\t" .. (if seen.conflict then "1" else "0"),
	}
	for _, key in seen.checks do
		table.insert(out, "check\t" .. escape(key))
	end
	for _, id in seen.comments do
		table.insert(out, "comment\t" .. escape(id))
	end
	return table.concat(out, "\n")
end

--- M.encode's text as what was seen; nil when it is not that.
function M.decode(text: string): Seen?
	local seen = M.fresh("")
	local branch = false
	for line in string.gmatch(text, "[^\n]+") do
		local tab = string.find(line, "\t", 1, true)
		if not tab then
			return nil
		end
		local name, value = string.sub(line, 1, tab - 1), field(string.sub(line, tab + 1))
		if name == "branch" then
			seen.branch, branch = value, true
		elseif name == "pr" then
			seen.pr = tonumber(value) or 0
		elseif name == "done" then
			seen.done = value == "1"
		elseif name == "conflict" then
			seen.conflict = value == "1"
		elseif name == "check" then
			table.insert(seen.checks, value)
		elseif name == "comment" then
			table.insert(seen.comments, value)
		end
	end
	return if branch then seen else nil
end

local function has(list: { string }, item: string): boolean
	return table.find(list, item) ~= nil
end

--- What is new in `pr` (decoded `gh pr view --json`) since `seen`, and what
--- the thread has seen now. nil: nothing to report.
function M.check(pr: any, seen: Seen): (Report?, Seen)
	local number = tonumber(pr.number) or 0
	local first = seen.pr ~= number
	local now: Seen = {
		branch = seen.branch,
		pr = number,
		done = false,
		checks = if first then {} else seen.checks,
		comments = if first then {} else seen.comments,
		conflict = if first then false else seen.conflict,
	}
	if pr.state ~= "OPEN" then
		now.done = true
		return nil, now
	end

	local failing = M.failing(pr.statusCheckRollup)
	local fresh: { Failing } = {}
	local keys: { string } = {}
	for _, f in failing do
		table.insert(keys, f.Key)
		if not has(now.checks, f.Key) then
			table.insert(fresh, f)
		end
	end
	now.checks = keys

	local conflict = pr.mergeable == "CONFLICTING"
	local newConflict = conflict and not now.conflict
	now.conflict = conflict

	local said: { Comment } = {}
	local ids = table.clone(now.comments)
	for _, c in comments(pr) do
		if not has(ids, c.id) then
			if not first then
				table.insert(said, { Author = c.author, Body = c.body })
			end
			table.insert(ids, c.id)
		end
	end
	while #ids > KEPT_COMMENTS do
		table.remove(ids, 1)
	end
	now.comments = ids

	if #fresh == 0 and not newConflict and #said == 0 then
		return nil, now
	end
	local url = if type(pr.url) == "string" then pr.url else ""
	return { Pr = number, Url = url, Failing = fresh, Conflict = newConflict, Comments = said }, now
end

--- What a chip says when the report before it (`old`) was never sent:
--- `new` with what `old` said that still holds, so a later comment never
--- drops a failure the user has not seen on a sent message. Checks of `old`
--- that still fail (they are in `now.checks`) stay, as does its conflict
--- while the PR still has it, and its comments. A report on another PR
--- replaces it.
function M.merge(old: Report, new: Report, now: Seen): Report
	if old.Pr ~= new.Pr then
		return new
	end
	local failing: { Failing } = {}
	local keys: { string } = {}
	for _, f in new.Failing do
		table.insert(keys, f.Key)
	end
	for _, f in old.Failing do
		if has(now.checks, f.Key) and not has(keys, f.Key) then
			table.insert(failing, f)
			table.insert(keys, f.Key)
		end
	end
	for _, f in new.Failing do
		table.insert(failing, f)
	end
	local merged: { Comment } = table.clone(old.Comments)
	for _, c in new.Comments do
		local again = false
		for _, o in old.Comments do
			if o.Author == c.Author and o.Body == c.Body then
				again = true
				break
			end
		end
		if not again then
			table.insert(merged, c)
		end
	end
	return {
		Pr = new.Pr,
		Url = if new.Url ~= "" then new.Url else old.Url,
		Failing = failing,
		Conflict = new.Conflict or (old.Conflict and now.conflict),
		Comments = merged,
	}
end

--- `text` cut to at most `max` bytes, at a character boundary (Prompt
--- refuses a body that is not UTF-8), with "(cut)" after it.
function M.cut(text: string, max: number): string
	if #text <= max then
		return text
	end
	-- The start of the character that byte max + 1 is in.
	local at = utf8.offset(text, 0, max + 1) or (max + 1)
	return string.sub(text, 1, at - 1) .. "\n(cut)"
end

local function plural(n: number, one: string, many: string): string
	return n .. " " .. (if n == 1 then one else many)
end

--- "2 failing checks · merge conflict · 1 new comment".
function M.summary(report: Report): string
	local parts = {}
	if #report.Failing > 0 then
		table.insert(parts, plural(#report.Failing, "failing check", "failing checks"))
	end
	if report.Conflict then
		table.insert(parts, "merge conflict")
	end
	if #report.Comments > 0 then
		table.insert(parts, plural(#report.Comments, "new comment", "new comments"))
	end
	return table.concat(parts, " · ")
end

--- The chip's title: "git: PR #212 · 2 failing checks".
function M.title(report: Report): string
	return "git: PR #" .. report.Pr .. " · " .. M.summary(report)
end

--- The last `n` lines of `text`.
function M.tail(text: string, n: number): string
	local lines = string.split((string.gsub(text, "\r\n", "\n")), "\n")
	while #lines > 0 and lines[#lines] == "" do
		table.remove(lines)
	end
	local from = math.max(1, #lines - n + 1)
	return table.concat(lines, "\n", from, #lines)
end

--- The chip's body: what failed (with each log tail in `logs`, by check
--- key), the conflict, and the new comments.
function M.body(report: Report, logs: { [string]: string }): string
	local out = { "PR #" .. report.Pr .. (if report.Url ~= "" then " " .. report.Url else "") }
	if #report.Failing > 0 then
		table.insert(out, "")
		table.insert(out, "Failing checks:")
		for _, f in report.Failing do
			table.insert(out, "- " .. f.Name .. (if f.Url then " " .. f.Url else ""))
		end
		for _, f in report.Failing do
			local log = logs[f.Key]
			if log and log ~= "" then
				table.insert(out, "")
				table.insert(out, "Log of " .. f.Name .. " (last lines):")
				table.insert(out, log)
			end
		end
	end
	if report.Conflict then
		table.insert(out, "")
		table.insert(out, "The branch has merge conflicts with its base.")
	end
	if #report.Comments > 0 then
		table.insert(out, "")
		table.insert(out, "New comments:")
		for _, c in report.Comments do
			table.insert(out, "@" .. c.Author .. ": " .. c.Body)
		end
	end
	return table.concat(out, "\n")
end

return M
