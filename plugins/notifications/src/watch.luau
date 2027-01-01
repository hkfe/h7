--!strict
-- What the threads' log entries mean for notes, kept apart from H7 so
-- tests can feed it entries. apply() takes one entry of one thread, in log
-- order, and returns the notes it calls for; an approval or a question
-- returns a wait instead, and needs() says later whether it still waits.
--
-- Entries written before the plugin heard of a thread are history: they
-- set its name, folder and state, and send nothing.

local Json = require("./json")
local Text = require("./text")

local M = {}

-- The usage share that gets a note.
local NEAR_LIMIT = 0.95

export type Options = {
	needsYou: boolean,
	finished: boolean,
	finishedAfterS: number,
	errors: boolean,
	limits: boolean,
	previews: boolean,
}

export type Note = { Tag: string, Title: string, Body: string, Urgency: string }

export type Action = { Note: Note?, Wait: string? }

type Pending = { tool: string?, target: string?, question: string? }

type Thread = {
	name: string,
	title: string,
	cwd: string,
	busySince: number?,
	lastError: string?,
	lastText: string?,
	pending: { [string]: Pending },
}

type Share = { session: number, weekly: number, limited: boolean }

export type State = {
	threads: { [string]: Thread },
	limits: { [string]: Share },
}

function M.new(): State
	return { threads = {}, limits = {} }
end

local function thread(s: State, address: string): Thread
	local t = s.threads[address]
	if t == nil then
		t = { name = "", title = "", cwd = "", pending = {} }
		s.threads[address] = t
	end
	return t
end

-- The thread's name: the one you gave it, else (with previews) its title,
-- else its folder.
local function nameOf(t: Thread, previews: boolean): string
	if t.name ~= "" then
		return Text.firstLine(t.name, 60)
	end
	if previews and t.title ~= "" then
		return Text.firstLine(t.title, 60)
	end
	if t.cwd ~= "" then
		return Text.firstLine(Text.folder(t.cwd), 60)
	end
	return "A thread"
end

-- The highest share of each window across threads, and which are limited.
local function totals(s: State): Share
	local out = { session = 0, weekly = 0, limited = false }
	for _, l in s.limits do
		out.session = math.max(out.session, l.session)
		out.weekly = math.max(out.weekly, l.weekly)
	end
	return out
end

local function num(v: any): number?
	-- u64 fields come as strings in the log's JSON.
	return if type(v) == "number" then v elseif type(v) == "string" then tonumber(v) else nil
end

local function str(v: any): string
	return if type(v) == "string" then v else ""
end

--- The notes (or waits) one entry calls for. `live`: written after the
--- plugin heard of the thread. `at`: the entry's time in ms.
function M.apply(s: State, address: string, kind: string, data: any, at: number, live: boolean, o: Options): { Action }
	local t = thread(s, address)
	local d: { [string]: any } = if type(data) == "table" then data else {}
	local out: { Action } = {}
	local function note(tag: string, title: string, body: string, urgency: string?)
		if live then
			table.insert(out, { Note = { Tag = tag, Title = title, Body = body, Urgency = urgency or "normal" } })
		end
	end

	if kind == "thread.created" then
		t.cwd = str(d.cwd)
		t.title = str(d.title)
	elseif kind == "thread.renamed" then
		t.name = str(d.title)
	elseif kind == "thread.titled" then
		t.title = str(d.title)
	elseif kind == "thread.turn_started" then
		t.busySince = at
		t.lastError = nil
		t.lastText = nil
	elseif kind == "thread.text" then
		t.lastText = str(d.text)
	elseif kind == "thread.notice" then
		if d.level == "error" or d.level == "warn" then
			t.lastError = str(d.text)
		end
	elseif kind == "thread.turn_ended" then
		local started, why, lastText = t.busySince, t.lastError, t.lastText
		t.busySince, t.lastError, t.lastText = nil, nil, nil
		local name = nameOf(t, o.previews)
		-- An interrupted turn is one you stopped: nothing to tell.
		if d.status == "failed" then
			if o.errors then
				local body = if o.previews and why then Text.firstLine(why, 200) else "The turn ended with an error"
				note(address, name .. " failed", body)
			end
		elseif d.status == "completed" and o.finished then
			-- Some backends report no duration: then the time since it started.
			local took = num(d.duration_ms) or 0
			if took <= 0 and started then
				took = at - started
			end
			if took > o.finishedAfterS * 1000 then
				local body = "Done after " .. Text.took(took)
				if o.previews and lastText and lastText ~= "" then
					body ..= ": " .. Text.firstLine(lastText, 200)
				end
				note(address, name .. " finished", body)
			end
		end
	elseif kind == "thread.approval_needed" then
		local id = str(d.request_id)
		t.pending[id] = { tool = str(d.tool), target = M.target(str(d.input_json)) }
		if live and o.needsYou then
			table.insert(out, { Wait = id })
		end
	elseif kind == "thread.question" then
		local id = str(d.request_id)
		local first = if type(d.questions) == "table" then d.questions[1] else nil
		t.pending[id] = { question = if type(first) == "table" then str(first.question) else "" }
		if live and o.needsYou then
			table.insert(out, { Wait = id })
		end
	elseif kind == "thread.approval" or kind == "thread.answer" or kind == "thread.approval_cancelled" then
		t.pending[str(d.request_id)] = nil
	elseif kind == "thread.closed" then
		local wasBusy = t.busySince ~= nil
		t.busySince, t.lastError, t.pending = nil, nil, {}
		s.limits[address] = nil
		-- You closed it, busy or not: nothing went wrong.
		local reason = str(d.reason)
		if o.errors and wasBusy and reason ~= "closed" and reason ~= "" then
			local body = if o.previews then Text.firstLine(reason, 200) else "The agent stopped mid-turn"
			note(address, nameOf(t, o.previews) .. " stopped", body)
		end
	elseif kind == "thread.limits" then
		local was = totals(s)
		local before = s.limits[address]
		local now = { session = num(d.session) or 0, weekly = num(d.weekly) or 0, limited = d.limited == true }
		s.limits[address] = now
		local after = totals(s)
		if o.limits then
			if before and before.limited and not now.limited then
				note("limits", "Usage limit reset", "Your threads can run again")
			elseif after.session >= NEAR_LIMIT and was.session < NEAR_LIMIT then
				note("limits", "Usage at " .. math.floor(after.session * 100) .. "%", "of the 5-hour limit")
			elseif after.weekly >= NEAR_LIMIT and was.weekly < NEAR_LIMIT then
				note("limits", "Usage at " .. math.floor(after.weekly * 100) .. "%", "of the weekly limit")
			end
		end
	end
	return out
end

-- The input fields that say what a tool works on, in order.
local TARGETS = { "command", "file_path", "path", "url", "pattern", "query" }

--- What a tool call works on, from its input JSON: "" when none says.
function M.target(input: string): string
	local v = Json.decode(input)
	if type(v) ~= "table" then
		return ""
	end
	for _, key in TARGETS do
		if type(v[key]) == "string" and v[key] ~= "" then
			return v[key]
		end
	end
	return ""
end

-- What a tool call wants: the tool, and with previews what it works on.
local function wants(p: Pending, previews: boolean): string
	local name = Text.firstLine(if p.tool and p.tool ~= "" then p.tool else "a tool", 40)
	if previews and p.target and p.target ~= "" then
		return name .. ": " .. Text.firstLine(p.target, 160)
	end
	return name
end

--- The note for approval or question `id` of the thread, while it still
--- waits; nil once answered, cancelled or closed.
function M.needs(s: State, address: string, id: string, previews: boolean): Note?
	local t = s.threads[address]
	local p = if t then t.pending[id] else nil
	if t == nil or p == nil then
		return nil
	end
	local name = nameOf(t, previews)
	if p.question ~= nil then
		local body = "The agent asks you something"
		if previews and p.question ~= "" then
			body = Text.firstLine(p.question, 200)
		end
		return { Tag = address, Title = name .. " has a question", Body = body, Urgency = "critical" }
	end
	return {
		Tag = address,
		Title = name .. " needs you",
		Body = "Allow " .. wants(p, previews) .. "?",
		Urgency = "critical",
	}
end

return M
