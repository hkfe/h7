--!strict
-- Filing: /dispatch <message> asks a small model for a title, a kind and a
-- summary, asks once, on a card in the thread, whether to file, and on
-- File files the scrubbed issue and starts the agent. Cancel files
-- nothing. `/dispatch edit` + newline + title + newline + body files that
-- text as it is (scrubbed), without the model, after the same question.

local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Backends = h7:GetService("Backends")
local Agent = require("./agent")
local Gather = require("./gather")
local Prompt = require("./prompt")
local Shared = require("./shared")

local M = {}

--- A dispatch being filed, by the thread it came from.
type Filing = { key: string, confirming: boolean }

-- One at a time per thread.
local filing: { [string]: Filing } = {}

local function begin(thread: string): Filing?
	local current = filing[thread]
	if current and not current.confirming then
		Shared.note("A dispatch from this thread is still being filed", "warn")
		return nil
	end
	local f: Filing = { key = thread, confirming = false }
	filing[thread] = f
	return f
end

local function drop(f: Filing)
	if filing[f.key] == f then
		filing[f.key] = nil
	end
end

-- ---------------------------------------------------------------- filing

-- Files the issue: its number and URL, or why not. Only collaborators may
-- label, so a refused label files it again without.
local function create(issue: Agent.Issue, folder: string): (number?, string?, string?)
	local args =
		{ "issue", "create", "--repo", issue.repo, "--title", Prompt.issue_title(issue.title), "--body-file", "-" }
	local labelled = table.clone(args)
	table.insert(labelled, "--label")
	table.insert(labelled, "dispatch")
	local ran = Shared.gh(labelled, { input = issue.body, timeout = 120, cwd = folder })
	if not Shared.ok(ran) then
		local text = string.lower(if ran.result then ran.result.Stderr else "")
		if not string.find(text, "label", 1, true) then
			return nil, nil, "gh issue create: " .. Shared.why(ran)
		end
		ran = Shared.gh(args, { input = issue.body, timeout = 120, cwd = folder })
		if not Shared.ok(ran) then
			return nil, nil, "gh issue create: " .. Shared.why(ran)
		end
	end
	local url: string? = nil
	for line in string.gmatch((ran.result :: Shared.Result).Stdout, "[^\n]+") do
		if string.find(line, "/issues/%d+") then
			url = line
		end
	end
	local n = if url then tonumber(string.match(url, "/issues/(%d+)")) else nil
	if not n then
		return nil, nil, "gh issue create: no issue URL in its output"
	end
	return n, url, nil
end

type Pending = { filing: Filing, thread: string, issue: Agent.Issue, clone: Agent.Clone }

-- Files, then starts the agent: "Dispatched #n", or what failed.
local function post(p: Pending)
	local f, issue = p.filing, p.issue
	local n, url, err = create(issue, p.clone.folder)
	if not n then
		drop(f)
		Shared.note("Dispatch failed: " .. (err :: string), "error")
		return
	end
	local record: Shared.Record = {
		number = n,
		title = issue.title,
		repo = issue.repo,
		url = url,
		state = "running",
		origin = p.thread,
		folder = p.clone.folder,
		at = Shared.now(),
	}
	local thread, why = Agent.start(record, issue, p.clone, p.thread)
	drop(f)
	if not thread then
		record.state = "failed"
		record.error = why
		Shared.save(record)
		Shared.note("Dispatch #" .. n .. " failed: " .. (why :: string), "error")
		-- Filed already: the issue must not promise a fix nobody works on.
		local note = "H7 could not start the local agent for this issue ("
			.. Shared.scrub(why)
			.. "), so no fix is being worked on from this dispatch."
		Shared.gh({ "issue", "comment", tostring(n), "--repo", issue.repo, "--body-file", "-" }, { input = note, cwd = p.clone.folder })
		return
	end
	record.session = thread
	Shared.save(record)
	Shared.note("Dispatched #" .. n .. (if why then "; " .. why else ""), if why then "warn" else "ok")
end

-- ---------------------------------------------------------------- the question

local function cardId(thread: string): string
	return string.sub("confirm-" .. string.gsub(thread, "[^%w]", "-"), 1, 128)
end

-- One card before anything goes public: File or Cancel.
local function confirm(f: Filing, p: Pending)
	-- A newer /dispatch from this thread took over while this one was made.
	if filing[f.key] ~= f then
		return
	end
	f.confirming = true
	local id = cardId(p.thread)
	local answered = false
	UI:Mount({
		Id = id,
		Slot = "card",
		Target = p.thread,
		Title = "dispatch",
		Render = function()
			return UI.Stack({
				Children = {
					UI.Text({
						Text = "File \"" .. Prompt.issue_title(p.issue.title) .. "\" on " .. p.issue.repo .. "?",
					}),
					UI.Row({
						Children = {
							UI.Button({
								Text = "File",
								OnPress = function()
									if answered or filing[f.key] ~= f then
										return
									end
									answered = true
									f.confirming = false
									UI:Unmount(id)
									Tasks:Spawn(function()
										post(p)
									end)
								end,
							}),
							UI.Button({
								Text = "Cancel",
								OnPress = function()
									if answered then
										return
									end
									answered = true
									UI:Unmount(id)
									drop(f)
									Shared.note("Dispatch cancelled")
								end,
							}),
						},
					}),
				},
			})
		end,
	})
end

-- ---------------------------------------------------------------- the command

--- `/dispatch <message>` from `thread`.
function M.report(thread: string, message: string)
	local repo = Shared.repo()
	local clone, missing = Agent.clone(thread, repo)
	if not clone then
		Shared.note("Dispatch: " .. (missing :: string), "warn")
		return
	end
	local f = begin(thread)
	if not f then
		return
	end
	local raw = Gather.details(thread)
	local clean = Shared.scrub(message, raw)
	-- The model sees the details without the base; the issue gets both.
	local info = Shared.scrub(raw, message)
	-- With the thread: its text goes only to the account the thread is on.
	local prompt = Prompt.summary(clean, info)
	local answer, err = Backends:Complete(nil, Shared.setting("model"), nil, prompt, 300, thread):Await()
	local text: string? = nil
	if answer then
		local a: any = answer
		text = if type(a) == "string" then a elseif type(a) == "table" then a.Text else nil
	end
	local title, summary, kind = Prompt.parse(text)
	title = Shared.scrub(title or Prompt.one_line(clean, 70), message, raw)
	if summary then
		summary = Shared.scrub(summary, message, raw)
	else
		summary = "(no summary: " .. Shared.scrub(if err then err.message else "the model gave none") .. ")"
	end
	local base = Gather.base(repo, clone.folder)
	local check = Shared.scrub(base.line, message, raw)
	local full = Shared.scrub(Gather.details(thread, check), message)
	confirm(f, {
		filing = f,
		thread = thread,
		issue = {
			repo = repo,
			title = title :: string,
			kind = kind,
			body = Prompt.body(clean, summary :: string, full),
			base = base.branch,
			check = check,
		},
		clone = clone,
	})
end

--- `/dispatch edit` + newline + title + newline + body, from `thread`.
function M.edit(thread: string, text: string)
	local title, body = string.match(text, "^%s*([^\n]+)\n(.*)$")
	if title then
		title = string.gsub(title, "%s+$", "")
	end
	if body then
		body = string.gsub(string.gsub(body, "^%s+", ""), "%s+$", "")
	end
	if not title or title == "" or not body or body == "" then
		Shared.note("dispatch edit: the first line is the title, then the body", "warn")
		return
	end
	local repo = Shared.repo()
	local clone, missing = Agent.clone(thread, repo)
	if not clone then
		Shared.note("Dispatch: " .. (missing :: string), "warn")
		return
	end
	local f = begin(thread)
	if not f then
		return
	end
	-- What the user wrote goes out as they wrote it, scrubbed once more.
	local clean = Shared.scrub(title, body :: string)
	local base = Gather.base(repo, clone.folder)
	confirm(f, {
		filing = f,
		thread = thread,
		issue = {
			repo = repo,
			title = clean,
			kind = "fix",
			body = Prompt.branded(Shared.scrub(body, title)),
			base = base.branch,
			check = Shared.scrub(base.line),
		},
		clone = clone,
	})
end

--- A closed thread takes its filing guard with it.
function M.forget(thread: string)
	filing[thread] = nil
end

return M
