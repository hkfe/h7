--!strict
-- status: each thread's context, cost and usage limits in the status line,
--
--   ━───── 21%  $1.84  5h 42%  week 18%
--
-- one status segment per thread, targeted at it, so a window shows the
-- one of the thread it shows. It is drawn from the thread's typed events
-- (Threads.Events): turn_ended says how full the context is and what the
-- turn cost, limits what the backend says of the account's usage windows,
-- route_changed that the thread left that account.
-- The first time it hears of a thread (at start, or from an event), it
-- reads those entries back from the thread's log, so a reopened chat shows
-- its whole cost.

local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Threads = h7:GetService("Threads")

local Json = require("./json")
local Parts = require("./parts")

-- A plugin holds at most 64 mounts: past this, the segment drawn least
-- recently goes to make room.
local MAX_SEGMENTS = 48
-- Log entries read back per page.
local PAGE = 500

-- thread address -> what its entries said.
local states: { [string]: Parts.State } = {}
-- Threads whose log is read back, or being read.
local known: { [string]: boolean } = {}
-- Threads whose log is being read: they draw once it is read.
local reading: { [string]: boolean } = {}
-- thread -> the line its segment shows now.
local shown: { [string]: string } = {}
local shownCount = 0
-- thread -> when its segment was last drawn, counted in draws.
local drawnAt: { [string]: number } = {}
local draws = 0

local WANTED: { [string]: boolean } = {}
for _, kind in Parts.KINDS do
	WANTED[kind] = true
end

-- 14:05, on this machine's clock.
local function clock(ms: number): string
	return os.date("%H:%M", ms // 1000) :: string
end

local function stateOf(thread: string): Parts.State
	local s = states[thread]
	if not s then
		s = Parts.new()
		states[thread] = s
	end
	return s
end

local function hide(thread: string)
	if shown[thread] then
		UI:Unmount(Parts.id(thread))
		shown[thread] = nil
		drawnAt[thread] = nil
		shownCount -= 1
	end
end

-- Takes down the segment drawn least recently.
local function evict()
	local oldest = Parts.leastRecent(drawnAt)
	if oldest then
		hide(oldest)
	end
end

local draw: (thread: string) -> ()

-- The one timer that takes a limit down at its reset, and when it fires.
local wake: Timer? = nil
local wakeAt = math.huge

-- Draws again at `at`, unless the timer fires sooner anyway.
local function wakeBy(at: number)
	if at >= wakeAt then
		return
	end
	if wake then
		wake:Remove()
	end
	wakeAt = at
	wake = Tasks:Delay(math.max(at - Tasks:Now(), 0), function()
		wake, wakeAt = nil, math.huge
		local threads = {}
		for thread in shown do
			if states[thread] and Parts.resetsAt(states[thread]) then
				table.insert(threads, thread)
			end
		end
		for _, thread in threads do
			draw(thread)
		end
	end)
end

draw = function(thread: string)
	local s = states[thread]
	local now = Tasks:Now()
	local line = if s then Parts.parts(s, clock, now) else {}
	local resets = if s then Parts.resetsAt(s) else nil
	if resets and resets > now then
		wakeBy(resets)
	end
	if #line == 0 then
		hide(thread)
		return
	end
	local words = {}
	for _, piece in line do
		table.insert(words, piece.Tone .. ":" .. piece.Text)
	end
	local key = table.concat(words, "\0")
	draws += 1
	drawnAt[thread] = draws
	if shown[thread] == key then
		return
	end
	if not shown[thread] then
		if shownCount >= MAX_SEGMENTS then
			evict()
		end
		shownCount += 1
	end
	shown[thread] = key
	UI:Mount({
		Id = Parts.id(thread),
		Slot = "status",
		Target = thread,
		Render = function()
			local children = {}
			for _, piece in line do
				table.insert(children, UI.Text({ Text = piece.Text, Tone = piece.Tone }))
			end
			return UI.Row({ Children = children })
		end,
	})
end

local function forget(thread: string)
	hide(thread)
	states[thread] = nil
	known[thread] = nil
end

-- A subagent's own log: its parent thread speaks for it.
local function skipped(thread: string): boolean
	return string.find(thread, "/agent/", 1, true) ~= nil
end

-- Reads the thread's turn ends, limits and moves back from its log, then draws.
local function readBack(thread: string)
	if known[thread] or skipped(thread) then
		return
	end
	known[thread] = true
	reading[thread] = true
	Tasks:Spawn(function()
		local after, hash = 0, nil
		while true do
			local stream = Threads:Transcript(thread, after, hash, PAGE)
			local count, failed = 0, false
			while true do
				local entry, err = stream:Next()
				if err then
					print("threads.transcript " .. thread .. ": " .. err.message)
					failed = true
					break
				end
				if entry == nil then
					break
				end
				count += 1
				after, hash = entry.Seq, entry.Hash
				-- Not once the thread is closed.
				if WANTED[entry.Kind] and entry.Json ~= "" and known[thread] then
					local data = Json.decode(entry.Json)
					if type(data) == "table" then
						Parts.apply(stateOf(thread), entry.Kind, entry.Seq, Parts.fromJson(data))
					end
				end
			end
			if failed or count < PAGE then
				break
			end
		end
		reading[thread] = nil
		-- Closed while it was read: nothing to draw.
		if known[thread] then
			draw(thread)
		end
	end)
end

local connect: () -> ()

local function onEvent(ev: ThreadsEvent)
	local thread = ev.Thread
	if skipped(thread) then
		return
	end
	if ev.Kind == "thread.closed" then
		forget(thread)
		return
	end
	if WANTED[ev.Kind] then
		Parts.apply(stateOf(thread), ev.Kind, ev.Seq, ev.Body :: any)
	end
	if not known[thread] then
		-- What came before this event; it draws when read.
		readBack(thread)
	elseif not reading[thread] then
		draw(thread)
	end
end

local function onError(code: string, lastSeq: number, message: string)
	print("threads.events: " .. code .. " after seq " .. lastSeq .. ": " .. message)
	if code ~= "h7/svc_busy" then
		return
	end
	-- Fell behind: listen again, and read every thread's log again.
	local threads = {}
	for thread in known do
		table.insert(threads, thread)
	end
	connect()
	for _, thread in threads do
		known[thread] = nil
		states[thread] = nil
		readBack(thread)
	end
end

connect = function()
	Threads.Events:Connect({ Kinds = { "turn_ended", "limits", "route_changed", "closed" } }, onEvent, onError)
end

connect()

Tasks:Spawn(function()
	local list, err = Threads:List(nil, MAX_SEGMENTS):Await()
	if err then
		print("threads.list: " .. err.message)
		return
	end
	for _, info in list or {} do
		-- A closed thread never draws again.
		if info.State ~= "closed" then
			readBack(info.Address)
		end
	end
end)
