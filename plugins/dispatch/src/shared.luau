--!strict
-- What the other modules share: settings, scrubbing, gh and git runs, the
-- dispatch records and toasts.

local Settings = h7:GetService("Settings")
local Secrets = h7:GetService("Secrets")
local Exec = h7:GetService("Exec")
local Storage = h7:GetService("Storage")
local Sessions = h7:GetService("Sessions")
local Tasks = h7:GetService("Tasks")
local UI = h7:GetService("UI")
local Prompt = require("./prompt")

local M = {}

-- The dispatches /dispatch status lists.
M.KEPT = 20

--- A dispatch that was filed: its issue and what became of it. state is
--- running, done or failed. session is the agent's thread, origin the
--- thread it was filed from (for the last toast).
export type Record = {
	number: number,
	title: string,
	repo: string,
	url: string?,
	state: string,
	pr: string?,
	error: string?,
	session: string?,
	origin: string?,
	at: number,
}

local store = Storage:GetStore<<Record>>("dispatches")

-- ---------------------------------------------------------------- settings

function M.repo(): string
	return Settings:String("repo"):Get()
end

--- A string setting, or nil when it is empty.
function M.setting(key: string): string?
	local value = Settings:String(key):Get()
	return if value ~= "" then value else nil
end

function M.maybe(key: string): string?
	local value = Settings:MaybeString(key):Get()
	return if value ~= nil and value ~= "" then value else nil
end

-- ---------------------------------------------------------------- scrubbing

--- `text` scrubbed of the user's names wherever they are: the one in the
--- H7 home's path (`C:\Users\alice\.h7`), and those in the home paths of
--- `others` (a title is scrubbed of the name only its body's path shows).
function M.scrub(text: string?, ...: string): string
	local names = Secrets:NamesIn(h7:About().Home)
	for _, other in { ... } do
		for _, name in Secrets:NamesIn(other) do
			table.insert(names, name)
		end
	end
	return Secrets:Redact(text or "", names)
end

--- The H7 home in `text` as `<h7-home>`, then scrubbed: what goes public.
--- `scrub` still knows the user name the home's path had.
function M.redact(text: string): string
	local home = h7:About().Home
	if home ~= "" then
		for _, form in { home, (string.gsub(home, "\\", "/")), (string.gsub(home, "/", "\\")) } do
			local i = string.find(string.lower(text), string.lower(form), 1, true)
			while i do
				text = string.sub(text, 1, i - 1) .. "<h7-home>" .. string.sub(text, i + #form)
				i = string.find(string.lower(text), string.lower(form), i + 9, true)
			end
		end
	end
	return M.scrub(text)
end

-- ---------------------------------------------------------------- runs

--- What one run of gh or git gave: its result, or the error that kept it
--- from running.
export type Ran = { result: RunResult?, err: H7Error? }

export type RunOpts = { cwd: string?, input: string?, timeout: number? }

function M.run(program: string, args: { string }, opts: RunOpts?): Ran
	local o: RunOpts = opts or {}
	local result, err = Exec:Run({
		Program = program,
		Args = args,
		Cwd = o.cwd,
		Input = o.input,
		TimeoutMs = (o.timeout or 60) * 1000,
	}):Await()
	return { result = result, err = err }
end

function M.gh(args: { string }, opts: RunOpts?): Ran
	return M.run("gh", args, opts)
end

function M.ok(ran: Ran): boolean
	return ran.result ~= nil and ran.result.Code == 0
end

--- The trimmed stdout of a run that went well, else nil.
function M.out(ran: Ran): string?
	if not M.ok(ran) then
		return nil
	end
	local result = ran.result :: RunResult
	local text = string.gsub(string.gsub(result.Stdout, "^%s+", ""), "%s+$", "")
	return if text ~= "" then text else nil
end

--- Why a run failed, scrubbed.
function M.why(ran: Ran): string
	if ran.err then
		return M.scrub(ran.err.message)
	end
	local result = ran.result :: RunResult
	local text = if result.Stderr ~= "" then result.Stderr else result.Stdout
	return M.scrub(string.format("exit %d: %s", result.Code, Prompt.one_line(text, 160)))
end

--- Why a service call failed, scrubbed.
function M.because(err: H7Error?): string
	return M.scrub(if err then err.message else "unknown error")
end

-- Your GitHub login, once read (`gh api user`).
local me: string? = nil

--- `gh pr list` of the pull requests from `branch` of `repo` (any state)
--- that are this dispatch's: from the repo's own branch, which the H7
--- Dispatch App opens, or opened by you (the agent's fallback, or a
--- fork's). `--head` matches the branch name in any fork, so others' are
--- left out. Without your login (`gh api user` failed) only the repo's own
--- branch's. `fields` are the --json fields; `jq` applies to the list.
function M.dispatch_prs(repo: string, branch: string, fields: string, jq: string): Ran
	if not me then
		local login = string.match(M.out(M.gh({ "api", "user", "--jq", ".login" })) or "", "^([%w%-]+)$")
		me = login
	end
	local yours = if me then " or .author.login == \"" .. me .. "\"" else ""
	local mine = "[.[] | select((.isCrossRepository | not)" .. yours .. ")]"
	return M.gh({
		"pr",
		"list",
		"--repo",
		repo,
		"--head",
		branch,
		"--state",
		"all",
		"--json",
		fields .. ",isCrossRepository,author",
		"--jq",
		mine .. jq,
	})
end

-- ---------------------------------------------------------------- records

--- Every kept dispatch, newest first.
function M.records(): { Record }
	local out: { Record } = {}
	for _, key in store:Keys() do
		local record = store:Get(key)
		if record then
			table.insert(out, record :: Record)
		end
	end
	table.sort(out, function(a: Record, b: Record): boolean
		if a.at ~= b.at then
			return a.at > b.at
		end
		return a.number > b.number
	end)
	return out
end

function M.record(number: number): Record?
	return store:Get(tostring(number))
end

--- The dispatch with this agent thread, if any.
function M.by_session(id: string): Record?
	for _, record in M.records() do
		if record.session == id then
			return record
		end
	end
	return nil
end

--- Keeps `record`, and only the newest KEPT.
function M.save(record: Record)
	store:Set(tostring(record.number), record)
	local all = M.records()
	for i = M.KEPT + 1, #all do
		store:Remove(tostring(all[i].number))
	end
end

function M.now(): number
	return Tasks:Now()
end

-- ---------------------------------------------------------------- toasts

--- One short line in the windows showing the chat `origin` (a thread id),
--- or in every window when it is gone.
function M.toast(origin: string?, text: string, level: Level?)
	local session = if origin then Sessions:Get(origin) else nil
	UI:Toast(session, text, level)
end

return M
