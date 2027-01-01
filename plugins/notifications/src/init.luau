--!strict
-- notifications: an OS notification when a thread needs you, when it
-- finishes a long turn, when it fails, and when the usage limit comes near
-- or resets.
--
-- It hears every entry the threads of this H7 write (threads.appended) and
-- reads the ones that matter with threads.transcript, a page at a time
-- from where it last read. src/watch.luau decides what each entry means.
--
-- An approval or a question is announced when it still waits after
-- needs_you_after_s. Notes about one thread are at most one every 10
-- seconds, except that an approval or a question always gets through.
-- A note names the thread only by the name you gave it, else its folder,
-- and says what happened ("Allow Bash?"), never what was typed or written,
-- unless previews = true. Nothing is sent in quiet hours.

local Notify = h7:GetService("Notify")
local Threads = h7:GetService("Threads")
local Settings = h7:GetService("Settings")
local Tasks = h7:GetService("Tasks")
local Json = require("./json")
local Text = require("./text")
local Watch = require("./watch")

-- Notes about one thread, at most one per this many milliseconds.
local GAP_MS = 10000

-- The entries that can call for a note or name a thread: others are read
-- on the way, but do not start a read.
local WANTED: { [string]: boolean } = {
	["thread.created"] = true,
	["thread.renamed"] = true,
	["thread.turn_ended"] = true,
	["thread.approval_needed"] = true,
	["thread.question"] = true,
	["thread.approval"] = true,
	["thread.answer"] = true,
	["thread.approval_cancelled"] = true,
	["thread.closed"] = true,
	["thread.limits"] = true,
}

local needsYou = Settings:Bool("needs_you")
local needsYouAfter = Settings:Number("needs_you_after_s")
local finished = Settings:Bool("finished")
local finishedAfter = Settings:Number("finished_after_s")
local errors = Settings:Bool("errors")
local limits = Settings:Bool("limits")
local quietHours = Settings:String("quiet_hours")
local previews = Settings:Bool("previews")

local state = Watch.new()
-- When each tag last got a note.
local lastNote: { [string]: number } = {}

type Cursor = { seq: number, hash: buffer? }
-- Where each thread was last read, and the first seq heard live: entries
-- before it are history.
local cursor: { [string]: Cursor } = {}
local liveFrom: { [string]: number } = {}
-- The last seq heard for each thread.
local lastHeard: { [string]: number } = {}
-- Threads being read now, and threads with entries not read yet.
local reading: { [string]: boolean } = {}
local behind: { [string]: boolean } = {}

local function options(): Watch.Options
	return {
		needsYou = needsYou:Get(),
		finished = finished:Get(),
		finishedAfterS = finishedAfter:Get(),
		errors = errors:Get(),
		limits = limits:Get(),
		previews = previews:Get(),
	}
end

local function quiet(): boolean
	local t = os.date("*t", Tasks:Now() // 1000)
	return Text.quietAt(quietHours:Get(), t.hour * 60 + t.min)
end

local function send(note: Watch.Note)
	if quiet() then
		return
	end
	local now = Tasks:Now()
	-- An approval or a question always gets through; others wait their gap.
	local last = lastNote[note.Tag]
	if note.Urgency ~= "critical" and last and now - last < GAP_MS then
		return
	end
	lastNote[note.Tag] = now
	Tasks:Spawn(function()
		local _, err = Notify:Send(Text.cut(note.Title, 100), Text.cut(note.Body, 300), "h7-" .. note.Tag, note.Urgency)
			:Await()
		if err then
			print("notify.send failed: " .. err.message)
		end
	end)
end

local function act(address: string, actions: { Watch.Action })
	for _, a in actions do
		if a.Note then
			send(a.Note)
		elseif a.Wait then
			local id = a.Wait
			Tasks:Delay(math.max(needsYouAfter:Get(), 0) * 1000, function()
				local note = Watch.needs(state, address, id, previews:Get())
				if note then
					send(note)
				end
			end)
		end
	end
end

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
								-- The log is not where it was: read it again, as history up
								-- to the last entry heard.
								cursor[address] = nil
								liveFrom[address] = lastHeard[address] or math.huge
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
						local live = entry.Seq >= (liveFrom[address] or math.huge)
						act(address, Watch.apply(state, address, entry.Kind, data, entry.TimeMs, live, options()))
					end
					if count == 0 or failed then
						break
					end
				end
			end
			reading[address] = false
		end)
	end)
	if not ok then
		reading[address] = false
	end
end

Threads.Appended:Connect(function(address: string, seq: number, kind: string)
	-- A subagent's own log: its parent thread speaks for it.
	if string.find(address, "/agent/", 1, true) then
		return
	end
	if liveFrom[address] == nil then
		liveFrom[address] = seq
	end
	lastHeard[address] = seq
	if WANTED[kind] then
		behind[address] = true
		catchUp(address)
	end
end)
