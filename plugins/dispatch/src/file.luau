--!strict
-- Filing: /dispatch <message> asks a small model for a title, a kind and a
-- summary, asks once, in one line, whether to file, and on Enter files the
-- scrubbed issue and starts the agent. Esc puts the command back in the
-- input. `/dispatch edit` + newline + title + newline + body files that
-- text as it is (scrubbed), without the model, after the same question.

local UI = h7:GetService("UI")
local Model = h7:GetService("Model")
local Agent = require("./agent")
local Gather = require("./gather")
local Prompt = require("./prompt")
local Shared = require("./shared")

local M = {}

--- A dispatch being filed, by the chat (or window) it came from.
type Filing = {
	key: string,
	title: string,
	confirming: boolean,
	origin: string?,
}

-- One at a time per chat.
local filing: { [string]: Filing } = {}

--- What Enter files in a window, and what Esc puts back.
type Pending = { filing: Filing, issue: Agent.Issue, clone: Agent.Clone, again: string }

local pending: { [number]: Pending } = {}

local function key_of(inv: Invocation): string
	return if inv.Session then inv.Session.Id else "window " .. tostring(inv.Window.Id)
end

-- A new dispatch for this chat, unless one is being filed. One whose
-- question is up but unanswered gives way: a new /dispatch means no window
-- shows that question any more.
local function begin(inv: Invocation, title: string): Filing?
	local key = key_of(inv)
	local current = filing[key]
	if current and not current.confirming then
		UI:Toast(inv.Window, "A dispatch from this chat is still being filed")
		return nil
	end
	local f: Filing = {
		key = key,
		title = title,
		confirming = false,
		origin = if inv.Session then inv.Session.Id else nil,
	}
	filing[key] = f
	return f
end

local function drop(f: Filing)
	if filing[f.key] == f then
		filing[f.key] = nil
	end
end

local function fail(f: Filing, text: string)
	drop(f)
	Shared.toast(f.origin, "Dispatch failed: " .. text, "error")
end

-- ---------------------------------------------------------------- filing

-- Files the issue: its number and URL, or why not. Only collaborators may
-- label, so a refused label files it again without.
local function create(issue: Agent.Issue): (number?, string?, string?)
	local args =
		{ "issue", "create", "--repo", issue.repo, "--title", Prompt.issue_title(issue.title), "--body-file", "-" }
	local labelled = table.clone(args)
	table.insert(labelled, "--label")
	table.insert(labelled, "dispatch")
	local ran = Shared.gh(labelled, { input = issue.body, timeout = 120 })
	if not Shared.ok(ran) then
		local text = string.lower(if ran.result then ran.result.Stderr else "")
		if not string.find(text, "label", 1, true) then
			return nil, nil, "gh issue create: " .. Shared.why(ran)
		end
		ran = Shared.gh(args, { input = issue.body, timeout = 120 })
		if not Shared.ok(ran) then
			return nil, nil, "gh issue create: " .. Shared.why(ran)
		end
	end
	local url: string? = nil
	for line in string.gmatch((ran.result :: RunResult).Stdout, "[^\n]+") do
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

-- Files, then starts the agent: "Dispatched #n", or what failed.
local function post(p: Pending)
	local f, issue = p.filing, p.issue
	local n, url, err = create(issue)
	if not n then
		return fail(f, err :: string)
	end
	local record: Shared.Record = {
		number = n,
		title = issue.title,
		repo = issue.repo,
		url = url,
		state = "running",
		origin = f.origin,
		at = Shared.now(),
	}
	local session, why = Agent.start(record, issue, p.clone)
	drop(f)
	if not session then
		record.state = "failed"
		record.error = why
		Shared.save(record)
		Shared.toast(f.origin, "Dispatch #" .. n .. " failed: " .. (why :: string), "error")
		-- Filed already: the issue must not promise a fix nobody works on.
		local note = "H7 could not start the local agent for this issue ("
			.. Shared.scrub(why)
			.. "), so no fix is being worked on from this dispatch."
		Shared.gh({ "issue", "comment", tostring(n), "--repo", issue.repo, "--body-file", "-" }, { input = note })
		return
	end
	record.session = session.Id
	Shared.save(record)
	Shared.toast(f.origin, "Dispatched #" .. n)
end

-- ---------------------------------------------------------------- the question

local question = UI:Float({
	Id = "confirm",
	Anchor = "bottom",
	Title = "dispatch",
	Keys = {
		enter = {
			Desc = "File the issue",
			Run = function(win: Window)
				local p = pending[win.Id]
				if not p then
					return
				end
				pending[win.Id] = nil
				p.filing.confirming = false
				M.question:Close(win)
				post(p)
			end,
		},
	},
	Render = function(_scope: Scope, _win: Window, props: any): Rendered
		local p: Pending = props
		return UI.Row({
			Children = {
				UI.Text({ Text = "File ", Color = "t2" }),
				UI.Text({ Text = "\"" .. Prompt.issue_title(p.issue.title) .. "\"", Color = "t1", Bold = true }),
				UI.Text({ Text = " on " .. p.issue.repo .. "?  ", Color = "t2" }),
				UI.Text({ Text = "Enter", Color = "accent", Bold = true }),
				UI.Text({ Text = " file · ", Color = "t3" }),
				UI.Text({ Text = "Esc", Color = "accent", Bold = true }),
				UI.Text({ Text = " cancel", Color = "t3" }),
			},
		})
	end,
})
M.question = question

-- Esc (or the window closing it) cancels: nothing is filed, and the
-- command goes back to the input.
question.Closed:Connect(function(win: Window)
	local p = pending[win.Id]
	if not p then
		return
	end
	pending[win.Id] = nil
	drop(p.filing)
	UI:Toast(win, "Dispatch cancelled")
	win:Compose(p.again)
end)

-- One line before anything goes public.
local function confirm(inv: Invocation, f: Filing, issue: Agent.Issue, clone: Agent.Clone, again: string)
	-- A newer /dispatch from this chat took over while this one was made.
	if filing[f.key] ~= f then
		return
	end
	local old = pending[inv.Window.Id]
	if old then
		drop(old.filing)
	end
	local p: Pending = { filing = f, issue = issue, clone = clone, again = again }
	f.confirming = true
	pending[inv.Window.Id] = p
	question:Open(inv.Window, p)
end

-- ---------------------------------------------------------------- the command

--- `/dispatch <message>`.
function M.report(inv: Invocation, message: string)
	local repo = Shared.repo()
	local session = inv.Session
	local clone, missing = Agent.clone(session, repo)
	if not clone then
		UI:Toast(inv.Window, "Dispatch: " .. (missing :: string), "warn")
		return
	end
	local raw = Gather.details(session)
	local clean = Shared.scrub(message, raw)
	local f = begin(inv, Prompt.one_line(clean, 70))
	if not f then
		return
	end
	-- The model sees the details without the base; the issue gets both.
	local info = Shared.scrub(raw, message)
	local answer, err = Model:Complete({
		Model = Shared.setting("model"),
		Prompt = Prompt.summary(clean, info),
		MaxTokens = 300,
	}):Await()
	local title, summary, kind = Prompt.parse(if answer then answer.Text else nil)
	title = Shared.scrub(title or Prompt.one_line(clean, 70), message, raw)
	if summary then
		summary = Shared.scrub(summary, message, raw)
	else
		summary = "(no summary: " .. Shared.scrub(if err then err.message else "the model gave none") .. ")"
	end
	f.title = title :: string
	local base = Gather.base(repo, session)
	local check = Shared.scrub(base.line, message, raw)
	local full = Shared.scrub(Gather.details(session, check), message)
	confirm(inv, f, {
		repo = repo,
		title = title :: string,
		kind = kind,
		body = Prompt.body(clean, summary :: string, full),
		base = base.branch,
		check = check,
	}, clone, "/dispatch " .. message)
end

--- `/dispatch edit` + newline + title + newline + body.
function M.edit(inv: Invocation, text: string, again: string)
	local title, body = string.match(text, "^%s*([^\n]+)\n(.*)$")
	if title then
		title = string.gsub(title, "%s+$", "")
	end
	if body then
		body = string.gsub(string.gsub(body, "^%s+", ""), "%s+$", "")
	end
	if not title or title == "" or not body or body == "" then
		UI:Toast(inv.Window, "dispatch edit: the first line is the title, then the body", "warn")
		return
	end
	local repo = Shared.repo()
	local clone, missing = Agent.clone(inv.Session, repo)
	if not clone then
		UI:Toast(inv.Window, "Dispatch: " .. (missing :: string), "warn")
		return
	end
	-- What the user wrote goes out as they wrote it, scrubbed once more.
	local clean = Shared.scrub(title, body :: string)
	local f = begin(inv, clean)
	if not f then
		return
	end
	local base = Gather.base(repo, inv.Session)
	confirm(inv, f, {
		repo = repo,
		title = clean,
		kind = "fix",
		body = Prompt.branded(Shared.scrub(body, title)),
		base = base.branch,
		check = Shared.scrub(base.line),
	}, clone, again)
end

--- A closed chat takes its filing guard with it.
function M.forget(session: Session)
	filing[session.Id] = nil
end

return M
