--!strict
-- autotitle: names each chat in 3 to 6 words with a small model, after your
-- first message, and checks the title again every N prompts or every N
-- minutes (whichever comes first), only when you sent something since.
-- A name you give (/rename) is kept: it stops naming that chat.
--
-- It hears each entry the threads write (threads.appended), reads them with
-- threads.transcript from where it last read each thread, asks a helper
-- model (backends.complete) and renames the thread at its own address.

local Threads = h7:GetService("Threads")
local Thread = h7:GetService("Thread")
local Backends = h7:GetService("Backends")
local Settings = h7:GetService("Settings")
local Storage = h7:GetService("Storage")
local Tasks = h7:GetService("Tasks")
local Chat = require("./chat")
local Json = require("./json")
local Queue = require("./queue")
local Title = require("./title")

-- The most tokens a title call may use. Thinking counts against it, so it
-- is roomy: a title is a few words, and the answer is cut to one line of
-- six words anyway.
local MAX_TOKENS = 2048
-- How long after a failed title it is asked once more.
local RETRY_MS = 60000

-- The entries that can make a chat due, or change what it knows.
local WANTED: { [string]: boolean } = {
	["thread.turn_ended"] = true,
	["thread.renamed"] = true,
	["thread.closed"] = true,
}

local model = Settings:String("model")
local everyPrompts = Settings:Number("every_prompts")
local everyMinutes = Settings:Number("every_minutes")

-- What it knows of each chat, by thread address.
local chats: { [string]: Chat.Chat } = {}
-- The title checks, one at a time for every chat together (see queue).
local queue = Queue.new()
-- Chats whose last title failed and wait for their one retry.
local retrying: { [string]: boolean } = {}

local function storeKey(address: string): string
	return "title:" .. address
end

local function remember(address: string, c: Chat.Chat)
	Tasks:Spawn(function()
		local _, err = Storage:Set(storeKey(address), buffer.fromstring(Chat.encode(c))):Await()
		if err then
			print("autotitle: could not keep the title check of " .. address .. ": " .. err.message)
		end
	end)
end

-- The chat as checked now, also when no title came of it: the next check
-- waits for a new prompt, so an idle chat costs nothing.
local function checked(address: string, c: Chat.Chat, seen: number)
	c.state.by_prompt = seen
	c.state.at_ms = Tasks:Now()
	remember(address, c)
end

local retitle: (address: string) -> ()

-- The check itself, in a task: due or not, then the model call.
local function checkTitle(address: string)
	local c = chats[address]
	if c == nil or c.closed or c.state.off then
		return
	end
	local rules = { EveryPrompts = everyPrompts:Get(), EveryMinutes = everyMinutes:Get() }
	if not Title.due(c.state, Tasks:Now(), rules) then
		return
	end
	local seen = c.state.prompts
	if #c.entries == 0 then
		print("autotitle: no text to title " .. address .. " from yet")
		checked(address, c, seen)
		return
	end
	-- With the thread: its text goes only to the account the thread is on.
	local prompt = Title.prompt(c.state.title, c.entries, c.state.first)
	local answer, err = Backends:Complete(nil, model:Get(), nil, prompt, MAX_TOKENS, address):Await()
	local title = if answer then Title.clean(answer.Text) else nil
	if title == nil then
		print("autotitle: the model gave no title: " .. (if err then err.message else "no title in its answer"))
		if not retrying[address] then
			retrying[address] = true
			Tasks:Delay(RETRY_MS, function()
				retitle(address)
			end)
			return
		end
		retrying[address] = nil
		checked(address, c, seen)
		return
	end
	retrying[address] = nil
	-- You may have named it while the model wrote.
	if c.state.off or c.closed then
		return
	end
	if title ~= c.state.title then
		c.given = title
		local _, renameErr = Thread:At(address):Rename(title):Await()
		if renameErr then
			print("autotitle: could not rename " .. address .. ": " .. renameErr.message)
		end
	end
	checked(address, c, seen)
end

-- Checks the chat's title once it is its turn: one chat at a time, and
-- once per chat however often it is asked for meanwhile.
retitle = function(address: string)
	queue.push(address, function(done: () -> ())
		Tasks:Spawn(function()
			checkTitle(address)
		end):Then(function(_value, err: H7Error?)
			done()
			if err then
				print("autotitle: the title check failed: " .. err.message)
			end
		end)
	end)
end

type Cursor = { seq: number, hash: buffer? }
local cursor: { [string]: Cursor } = {}
local reading: { [string]: boolean } = {}
local behind: { [string]: boolean } = {}
-- The first seq heard live per thread: a turn that ended before is history.
local liveFrom: { [string]: number } = {}

-- Reads the thread's new entries, a page at a time, until none is left;
-- the first time, its record from before a restart too.
local function catchUp(address: string)
	if reading[address] then
		return
	end
	reading[address] = true
	-- At most 32 tasks at once (h7/too_many): the thread stays behind, and
	-- its next entry tries again.
	local ok = pcall(function()
		Tasks:Spawn(function()
			if chats[address] == nil then
				local c = Chat.new()
				local stored = Storage:Get(storeKey(address)):Await()
				if stored then
					Chat.decode(c, buffer.tostring(stored))
				end
				chats[address] = c
			end
			local due = false
			while behind[address] do
				behind[address] = false
				while true do
					local at = cursor[address] or { seq = 0, hash = nil }
					local stream = Threads:Transcript(address, at.seq, at.hash, 0)
					local count, failed = 0, false
					while true do
						local entry, err = stream:Next()
						if err then
							print("autotitle: threads.transcript " .. address .. ": " .. err.message)
							failed = true
							break
						end
						if entry == nil then
							break
						end
						count += 1
						cursor[address] = { seq = entry.Seq, hash = entry.Hash }
						local data = if entry.Json ~= "" then Json.decode(entry.Json) else nil
						Chat.apply(chats[address], entry.Kind, if type(data) == "table" then data else {})
						if entry.Kind == "thread.turn_ended" and entry.Seq >= (liveFrom[address] or math.huge) then
							due = true
						end
					end
					if count == 0 or failed then
						break
					end
				end
			end
			reading[address] = false
			local c = chats[address]
			if c and c.closed then
				chats[address], cursor[address], liveFrom[address], retrying[address] = nil, nil, nil, nil
			elseif due then
				retitle(address)
			end
		end)
	end)
	if not ok then
		reading[address] = false
	end
end

Threads.Appended:Connect(function(address: string, seq: number, kind: string)
	-- A subagent's own log is not a chat.
	if string.find(address, "/agent/", 1, true) then
		return
	end
	if liveFrom[address] == nil then
		liveFrom[address] = seq
	end
	if WANTED[kind] then
		behind[address] = true
		catchUp(address)
	end
end)

-- The every-N-minutes check, for chats between turns.
Tasks:Every(60000, function()
	if everyMinutes:Get() <= 0 then
		return
	end
	for address, c in chats do
		if not c.busy and not c.closed then
			retitle(address)
		end
	end
end)
