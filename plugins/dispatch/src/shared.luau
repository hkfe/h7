--!strict
-- What the other modules share: settings, scrubbing, gh and git runs, the
-- dispatch records and notes.

local Settings = h7:GetService("Settings")
local Exec = h7:GetService("Exec")
local Storage = h7:GetService("Storage")
local Tasks = h7:GetService("Tasks")
local UI = h7:GetService("UI")
local Prompt = require("./prompt")
local Record = require("./record")
local Scrub = require("./scrub")

local M = {}

-- The dispatches /dispatch status lists.
M.KEPT = 20

export type Record = Record.Record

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

--- H7's home, when this H7 says.
function M.home(): string
	local about = (h7 :: any).About
	if type(about) ~= "function" then
		return ""
	end
	local ok, info = pcall(about, h7)
	return if ok and type(info) == "table" and type(info.Home) == "string" then info.Home else ""
end

--- `text` scrubbed of the user's names wherever they are: the one in the
--- H7 home's path, and those in the home paths of `others` (a title is
--- scrubbed of the name only its body's path shows), and of emails, tokens
--- and long ids.
function M.scrub(text: string?, ...: string): string
	local names = Scrub.names(M.home())
	for _, other in { ... } do
		for _, name in Scrub.names(other) do
			table.insert(names, name)
		end
	end
	return Scrub.redact(text or "", names)
end

--- The H7 home in `text` as `<h7-home>`, then scrubbed: what goes public.
function M.redact(text: string): string
	local home = M.home()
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

--- What one run of gh or git gave: its exit code and output, or the error
--- that kept it from running.
export type Result = { Code: number?, Stdout: string, Stderr: string }
export type Ran = { result: Result?, err: any }

export type RunOpts = { cwd: string?, input: string?, timeout: number? }

function M.run(program: string, args: { string }, opts: RunOpts?): Ran
	local o: RunOpts = opts or {}
	local stdin = if o.input then buffer.fromstring(o.input) else nil
	local result, err = Exec:Run(program, args, o.cwd, stdin, (o.timeout or 60) * 1000, {}):Await()
	if err or not result then
		return { result = nil, err = err or { message = program .. " gave no result" } }
	end
	local r: any = result
	return {
		result = {
			Code = r.Code,
			Stdout = if type(r.Stdout) == "buffer" then buffer.tostring(r.Stdout) else tostring(r.Stdout or ""),
			Stderr = if type(r.Stderr) == "buffer" then buffer.tostring(r.Stderr) else tostring(r.Stderr or ""),
		},
		err = nil,
	}
end

-- The clone folder gh runs in when a caller names none: H7 runs a
-- program only in a folder of a workspace (with no folder it refuses),
-- and gh needs none of its own. Set when dispatch finds the clone.
M.folder = nil :: string?

function M.gh(args: { string }, opts: RunOpts?): Ran
	local o: RunOpts = table.clone(opts or {})
	o.cwd = o.cwd or M.folder
	if not o.cwd then
		return { result = nil, err = { message = "no clone to run gh in: run /dispatch in a thread inside the clone, or set dispatch's clone setting" } }
	end
	return M.run("gh", args, o)
end

function M.git(folder: string, args: { string }): Ran
	return M.run("git", args, { cwd = folder })
end

function M.ok(ran: Ran): boolean
	return ran.result ~= nil and ran.result.Code == 0
end

--- The trimmed stdout of a run that went well, else nil.
function M.out(ran: Ran): string?
	if not M.ok(ran) then
		return nil
	end
	local result = ran.result :: Result
	local text = string.gsub(string.gsub(result.Stdout, "^%s+", ""), "%s+$", "")
	return if text ~= "" then text else nil
end

--- Why a run failed, scrubbed.
function M.why(ran: Ran): string
	if ran.err then
		return M.scrub(tostring(ran.err.message or ran.err))
	end
	local result = ran.result :: Result
	local text = if result.Stderr ~= "" then result.Stderr else result.Stdout
	return M.scrub(string.format("exit %s: %s", tostring(result.Code), Prompt.one_line(text, 160)))
end

--- Why a service call failed, scrubbed.
function M.because(err: any): string
	return M.scrub(if err and err.message then err.message else "unknown error")
end

-- Your GitHub login, once read (`gh api user`).
local me: string? = nil

--- `gh pr list` of the pull requests from `branch` of `repo` (any state)
--- that are this dispatch's: from the repo's own branch, which the H7
--- Dispatch App opens, or opened by you. `fields` are the --json fields;
--- `jq` applies to the list.
function M.dispatch_prs(repo: string, branch: string, fields: string, jq: string, folder: string?): Ran
	local at: RunOpts = { cwd = folder }
	if not me then
		local login = string.match(M.out(M.gh({ "api", "user", "--jq", ".login" }, at)) or "", "^([%w%-]+)$")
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
	}, at)
end

-- ---------------------------------------------------------------- records

local function key(number: number): string
	return "dispatch:" .. tostring(number)
end

--- Every kept dispatch, newest first.
function M.records(): { Record }
	local out: { Record } = {}
	local keys = Storage:Keys("dispatch:"):Await()
	for _, k in keys or {} do
		local stored = Storage:Get(k):Await()
		local record = if stored then Record.decode(buffer.tostring(stored)) else nil
		if record then
			table.insert(out, record)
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
	local stored = Storage:Get(key(number)):Await()
	return if stored then Record.decode(buffer.tostring(stored)) else nil
end

--- Keeps `record`, and only the newest KEPT.
function M.save(record: Record)
	local _, err = Storage:Set(key(record.number), buffer.fromstring(Record.encode(record))):Await()
	if err then
		print("dispatch: could not keep #" .. record.number .. ": " .. tostring(err.message))
		return
	end
	local all = M.records()
	for i = M.KEPT + 1, #all do
		Storage:Remove(key(all[i].number)):Await()
	end
end

function M.now(): number
	return Tasks:Now()
end

-- ----------------------------------------------------------------- notes

--- One short note that goes away by itself. It goes to the window that
--- ran the command, or to every window when no window did. A newer note
--- of the same group replaces the older one: "dispatch" unless named.
function M.note(text: string, tone: string?, group: string?)
	UI:Notify(text, { Tone = (tone or "normal") :: any, TtlMs = 10000, Group = group or "dispatch" })
end

return M
