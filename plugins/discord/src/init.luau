--!strict
-- discord: what you do in H7, on your Discord profile (Rich Presence).
--
-- One card for the whole machine, from every thread H7 holds: the one
-- waiting for you, else a working one. With none, the card is cleared.
--
--   Coding with Claude            (or "Working on <name · folder>")
--   Running Bash · 2 agents       ("Waiting for you", "Working")
--   00:42 elapsed                 (since that state began)
--
-- It hears each entry the threads write (threads.appended) and reads the
-- ones that change the card with threads.transcript, from where it last
-- read each thread. The card goes to Discord through the Activity service
-- at most once every 4 s (the latest).

local Threads = h7:GetService("Threads")
local Activity = h7:GetService("Activity")
local Settings = h7:GetService("Settings")
local Tasks = h7:GetService("Tasks")
local Card = require("./card")
local Json = require("./json")

-- At most one card per this many milliseconds.
local GAP_MS = 4000

-- The entries that change the card; others are read on the way.
local WANTED: { [string]: boolean } = {
	["thread.created"] = true,
	["thread.renamed"] = true,
	["thread.titled"] = true,
	["thread.session_started"] = true,
	["thread.model_changed"] = true,
	["thread.turn_started"] = true,
	["thread.turn_ended"] = true,
	["thread.tool_call"] = true,
	["thread.tool_result"] = true,
	["thread.approval_needed"] = true,
	["thread.question"] = true,
	["thread.approval"] = true,
	["thread.answer"] = true,
	["thread.approval_cancelled"] = true,
	["thread.closed"] = true,
}

local showTitle = Settings:Bool("show_title")
local showFolder = Settings:Bool("show_folder")
local showAction = Settings:Bool("show_action")
local showModel = Settings:Bool("show_model")
local modelImages = Settings:List("model_images")
local clientId = Settings:MaybeString("client_id")

type Facts = {
	cwd: string,
	name: string?,
	model: string?,
	busy: boolean,
	pending: { [string]: boolean },
	sinceMs: number,
	tool: Card.Tool?,
	toolId: string?,
}

-- What the card needs of each thread, by address.
local facts: { [string]: Facts } = {}

local function factsOf(address: string): Facts
	local f = facts[address]
	if f == nil then
		f = { cwd = "", busy = false, pending = {}, sinceMs = 0 }
		facts[address] = f
	end
	return f
end

local function str(v: any): string
	return if type(v) == "string" then v else ""
end

-- One log entry, in order.
local function apply(address: string, kind: string, d: { [string]: any }, at: number)
	local f = factsOf(address)
	local wasWaiting = next(f.pending) ~= nil
	if kind == "thread.created" then
		f.cwd = str(d.cwd)
		f.model = d.model
		f.name = d.title
	elseif kind == "thread.renamed" or kind == "thread.titled" then
		f.name = str(d.title)
	elseif kind == "thread.session_started" then
		f.model = str(d.model)
		if f.cwd == "" then
			f.cwd = str(d.cwd)
		end
	elseif kind == "thread.model_changed" then
		f.model = str(d.model)
	elseif kind == "thread.turn_started" then
		f.busy, f.sinceMs, f.tool, f.toolId = true, at, nil, nil
	elseif kind == "thread.turn_ended" then
		f.busy, f.sinceMs, f.tool, f.toolId = false, at, nil, nil
	elseif kind == "thread.tool_call" then
		f.tool, f.toolId = Card.tool(str(d.name), str(d.input_json)), str(d.id)
	elseif kind == "thread.tool_result" then
		-- The call is done: the card says "Working" while the agent thinks.
		if f.toolId == str(d.id) then
			f.tool, f.toolId = nil, nil
		end
	elseif kind == "thread.approval_needed" or kind == "thread.question" then
		f.pending[str(d.request_id)] = true
	elseif kind == "thread.approval" or kind == "thread.answer" or kind == "thread.approval_cancelled" then
		f.pending[str(d.request_id)] = nil
	elseif kind == "thread.closed" then
		facts[address] = nil
		return
	end
	if (next(f.pending) ~= nil) ~= wasWaiting then
		f.sinceMs = at
	end
end

local function card(): ActivityActivityInfo?
	local threads: { Card.Thread } = {}
	for address, f in facts do
		table.insert(threads, {
			Id = address,
			State = if next(f.pending) ~= nil then "waiting" elseif f.busy then "busy" else "idle",
			-- H7 0.6 does not tell plugins what clients show.
			Windows = 0,
			SinceMs = f.sinceMs,
			Cwd = f.cwd,
			Name = f.name,
			Model = f.model,
			Tool = if f.busy then f.tool else nil,
		})
	end
	return Card.activity(threads, {
		ShowTitle = showTitle:Get(),
		ShowFolder = showFolder:Get(),
		ShowAction = showAction:Get(),
		ShowModel = showModel:Get(),
		ModelImages = modelImages:Get(),
	})
end

-- The card last sent ("" for cleared, nil before the first), when, and
-- whether a send waits for the gap.
local sent: string? = nil
local sentAt = -math.huge
local queued = false

local function key(a: ActivityActivityInfo?, appId: string?): string
	if a == nil then
		return ""
	end
	return table.concat({
		appId or "",
		a.Details or "",
		a.State or "",
		tostring(a.Start),
		a.LargeText or "",
		a.SmallImage or "",
	}, "\0")
end

local function send()
	if queued then
		return
	end
	local wait = sentAt + GAP_MS - Tasks:Now()
	if wait > 0 then
		queued = true
		Tasks:Delay(wait, function()
			queued = false
			send()
		end)
		return
	end
	local now = card()
	local appId = Card.appId(clientId:Get())
	local k = key(now, appId)
	if k == sent then
		return
	end
	sent, sentAt = k, Tasks:Now()
	Tasks:Spawn(function()
		local err: H7Error?
		if now == nil then
			err = select(2, Activity:Clear():Await())
		else
			err = select(2, Activity:Set(now, appId):Await())
		end
		if err then
			-- Discord away or a setup problem: say it once, try again on the
			-- next change.
			print("discord: " .. err.message)
			sent = nil
		end
	end)
end

type Cursor = { seq: number, hash: buffer? }
local cursor: { [string]: Cursor } = {}
local reading: { [string]: boolean } = {}
local behind: { [string]: boolean } = {}

-- Reads the thread's new entries, a page at a time, until none is left.
local function catchUp(address: string)
	if reading[address] then
		return
	end
	reading[address] = true
	-- At most 32 tasks at once (h7/too_many): the thread stays behind, and
	-- its next entry tries again.
	local ok = pcall(function()
		Tasks:Spawn(function()
			while behind[address] do
				behind[address] = false
				while true do
					local at = cursor[address] or { seq = 0, hash = nil }
					local stream = Threads:Transcript(address, at.seq, at.hash, 0)
					local count, failed = 0, false
					while true do
						local entry, err = stream:Next()
						if err then
							print("threads.transcript " .. address .. ": " .. err.message)
							if h7:Is(err, "h7/threads_bad_position") and at.seq > 0 then
								-- The log is not where it was: read it again.
								cursor[address] = nil
								facts[address] = nil
								behind[address] = true
							end
							failed = true
							break
						end
						if entry == nil then
							break
						end
						count += 1
						cursor[address] = { seq = entry.Seq, hash = entry.Hash }
						local data = if entry.Json ~= "" then Json.decode(entry.Json) else nil
						apply(address, entry.Kind, if type(data) == "table" then data else {}, entry.TimeMs)
					end
					if count == 0 or failed then
						break
					end
				end
			end
			reading[address] = false
			if facts[address] == nil then
				cursor[address] = nil
			end
			send()
		end)
	end)
	if not ok then
		reading[address] = false
	end
end

Threads.Appended:Connect(function(address: string, _seq: number, kind: string)
	-- A subagent's own log: its thread speaks for it.
	if string.find(address, "/agent/", 1, true) then
		return
	end
	if WANTED[kind] then
		behind[address] = true
		catchUp(address)
	end
end)

Settings.Changed:Connect(function()
	sent = nil
	send()
end)

-- Unloaded or stopped: the card goes with it.
h7.Root:Cleanup(function()
	if sent ~= nil and sent ~= "" then
		Activity:Clear()
	end
end)
