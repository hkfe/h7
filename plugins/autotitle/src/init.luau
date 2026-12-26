--!strict
-- autotitle: names each chat in 3 to 6 words with a small model, after your
-- first message, and checks the title again every N prompts or every N
-- minutes (whichever comes first), only when you sent something since.
-- A name you give (/rename) is kept: it stops naming that chat.

local Sessions = h7:GetService("Sessions")
local Chat = h7:GetService("Chat")
local Model = h7:GetService("Model")
local Settings = h7:GetService("Settings")
local Storage = h7:GetService("Storage")
local Tasks = h7:GetService("Tasks")
local Log = h7:GetService("Log")
local Title = require("./title")
local Keep = require("./keep")
local Queue = require("./queue")

-- The most tokens a title call may use. Thinking counts against it and
-- H7 0.5.0 makes it a hard cap (the call fails past it, and is billed),
-- so it is roomy: a title is a few words, and the answer is cut to one
-- line of six words anyway.
local MAX_TOKENS = 2048
-- How long after a failed title it is asked once more.
local RETRY_MS = 60000
-- How long after H7 stopped a check (it ran too long) it is made again.
local STOPPED_MS = 1000

local model = Settings:String("model")
local everyPrompts = Settings:Number("every_prompts")
local everyMinutes = Settings:Number("every_minutes")

local titles = Keep.new(Storage:GetRecord<<Title.State>>("titles"), function(err: H7Error)
	Log:Problem("store_full", { why = err.message })
end)

-- The title checks, one at a time for every chat together (see queue).
local queue = Queue.new()

-- Chats whose last title failed and wait for their one retry, by session id.
local retrying: { [string]: boolean } = {}

-- Chats whose check H7 stopped and that is made once more, by session id.
local stopped: { [string]: boolean } = {}

-- Titles the model gave that no chat has yet, by session id: a check that
-- was stopped after the answer does not ask, and pay, again.
local given: { [string]: { title: string, first: string, seen: number } } = {}

-- Whether a failed title was shown as a notice in this run: once is
-- enough, the rest go to the log only.
local told = false

-- Your prompts sent before the chat had an id, by session id. H7 tells of a
-- new chat's first message before the backend names the chat, and the store
-- keys a chat by its id: they are folded in once it has one.
local early: { [string]: number } = {}

-- The threads whose messages autotitle has heard, by session id.
-- autotitle loads on a thread's first message ([load] on), and H7 does not
-- give a plugin the signal that loaded it (it was not listening yet), so a
-- chat it never heard from and holds nothing for counts its prompts from
-- the chat itself, once.
local heard: { [string]: boolean } = {}

local function save(session: Session, state: Title.State)
	titles.set(session, state)
end

-- The chat's state, with the prompts sent before it had an id. Only for a
-- chat with an id.
local function stateOf(session: Session): Title.State
	local state = titles.get(session) or Title.fresh()
	local count = early[session.Id]
	if count ~= nil then
		early[session.Id] = nil
		state.prompts += count
		save(session, state)
	end
	return state
end

-- The chat as checked now, also when no title came of it: the next check
-- waits for a new prompt, so an idle chat costs nothing. `seen` is the
-- prompt count when the check began: a prompt sent while the model wrote
-- still makes the chat due.
local function checked(session: Session, first: string, seen: number): Title.State
	local latest = stateOf(session)
	latest.by_prompt = seen
	latest.at_ms = Tasks:Now()
	if (latest.first or "") == "" then
		latest.first = first
	end
	return latest
end

-- Whether you named the chat (now or before autotitle saw it).
local function namedByYou(session: Session): boolean
	local info = Chat:Of(session)
	return info ~= nil and info.Name ~= nil and info.NamedBy ~= h7.Self.Name
end

-- Whether the thread has a name its chat does not have (yet): while a
-- change of agent moves it to another chat. It may be yours, and it is the
-- chat's a moment later.
local function nameMoves(session: Session): boolean
	local info = Chat:Of(session)
	return (info == nil or info.Name == nil) and (session.Name:Get() or "") ~= ""
end

-- Runs `fn` once the thread has a chat id (below).
local withChatId: (session: Session, fn: () -> ()) -> ()

-- The threads whose name was still moving at their check, by session id.
local moving: { [string]: boolean } = {}

local retitle: (session: Session) -> ()

-- No title came: logged, and asked once more a little later; if that
-- fails too, the chat waits for your next message, and the first such
-- failure of the run is shown as a notice.
local function noTitle(session: Session, why: string, first: string, seen: number)
	Log:Warn("the model gave no title", { why = why })
	if not retrying[session.Id] then
		retrying[session.Id] = true
		Tasks:Delay(RETRY_MS, function()
			retitle(session)
		end)
		return
	end
	retrying[session.Id] = nil
	if not told then
		told = true
		Log:Problem("no_answer", { why = why })
	end
	save(session, checked(session, first, seen))
end

-- Gives the chat the title the model gave, unless it has a name of yours.
local function giveTitle(session: Session)
	local new = given[session.Id]
	if new == nil then
		return
	end
	if not namedByYou(session) and not nameMoves(session) then
		local latest = checked(session, new.first, new.seen)
		if new.title ~= latest.title then
			latest.title = Chat:Rename(session, new.title) or new.title
		end
		save(session, latest)
	end
	given[session.Id] = nil
end

-- The check itself, in a task: due or not, then the model call.
local function checkTitle(session: Session)
	if session.ChatId:Get() == nil then
		return
	end
	if given[session.Id] then
		giveTitle(session)
		return
	end
	if nameMoves(session) then
		-- Once more, when it had the time to move. Else after the next turn.
		if not moving[session.Id] then
			moving[session.Id] = true
			Tasks:Delay(1000, function()
				if session.State:Get() ~= "ended" then
					retitle(session)
				end
				moving[session.Id] = nil
			end)
		end
		return
	end
	local state = stateOf(session)
	if namedByYou(session) then
		if not state.off then
			state.off = true
			save(session, state)
		end
		return
	end
	local rules = { EveryPrompts = everyPrompts:Get(), EveryMinutes = everyMinutes:Get() }
	if not Title.due(state, Tasks:Now(), rules) then
		return
	end
	local seen = state.prompts
	local first = state.first or ""
	-- No read, or no text to title from: a title from nothing could
	-- replace a good one. A failed read is a problem; a chat with no
	-- text yet (or a backend whose chats H7 cannot read) only a log
	-- line, as it would be one on every turn.
	local function skip(why: string, problem: boolean)
		if problem then
			Log:Problem("no_excerpt", { why = why })
		else
			Log:Info("no text to title the chat from yet")
		end
		save(session, checked(session, first, seen))
	end
	-- The newest entries, and the chat's first exchange: read once in
	-- full (the default limit), then kept in the store, as a long chat's
	-- newest entries no longer hold it.
	local entries, readErr = Chat:Transcript(session, if first == "" then nil else 60):Await()
	if entries == nil then
		skip(if readErr then readErr.message else "no answer", true)
		return
	end
	if first == "" then
		first = Title.first(entries)
	end
	if first == "" then
		skip("it has no text yet", false)
		return
	end
	local answer, err = Model:Complete({
		Model = model:Get(),
		Prompt = Title.prompt(state.title, entries, first),
		MaxTokens = MAX_TOKENS,
	}):Await()
	local title = if answer then Title.clean(answer.Text) else nil
	if title then
		given[session.Id] = { title = title, first = first, seen = seen }
	end
	-- The thread may have changed its agent while the model wrote, and
	-- have no chat until your next message: the title waits for it.
	if session.ChatId:Get() == nil then
		if title then
			retrying[session.Id] = nil
			withChatId(session, function()
				giveTitle(session)
			end)
		end
		return
	end
	if not title then
		noTitle(session, if err then err.message else "no title in its answer", first, seen)
		return
	end
	retrying[session.Id] = nil
	-- You may have renamed it while the model wrote.
	giveTitle(session)
end

-- Checks the chat's title once it is its turn: one chat at a time, and
-- once per chat however often it is asked for meanwhile.
retitle = function(session: Session)
	if session.ChatId:Get() == nil then
		return
	end
	queue.push(session.Id, function(done: () -> ())
		-- Then also hears of a check that H7 stopped (it ran too long),
		-- which pcall cannot catch: the queue would wait for it for ever.
		Tasks:Spawn(function()
			checkTitle(session)
		end):Then(function(_value, err: H7Error?)
			done()
			if err == nil then
				stopped[session.Id] = nil
				return
			end
			Log:Error("the title check failed", { why = err.message })
			-- Made once more, as you may send nothing for long; if that
			-- fails too, the chat waits for your next message.
			if stopped[session.Id] then
				stopped[session.Id] = nil
				if session.ChatId:Get() ~= nil then
					save(session, checked(session, "", stateOf(session).prompts))
				end
				return
			end
			stopped[session.Id] = true
			Tasks:Delay(STOPPED_MS, function()
				retitle(session)
			end)
		end)
	end)
end

Sessions.UserSent:Connect(function(session: Session, message: UserMessage)
	heard[session.Id] = true
	if message.From ~= "user" then
		return
	end
	if session.ChatId:Get() == nil then
		early[session.Id] = (early[session.Id] or 0) + 1
		return
	end
	local state = stateOf(session)
	state.prompts += 1
	save(session, state)
end)

-- Threads waiting for their chat id (see withChatId), by session id.
local waiting: { [string]: Connection } = {}

-- Runs `fn` once the thread has a chat id: now, or when H7 tells of it.
-- A new chat's first turn can end before its id reaches autotitle.
function withChatId(session: Session, fn: () -> ())
	if session.ChatId:Get() ~= nil then
		fn()
		return
	end
	if waiting[session.Id] then
		return
	end
	waiting[session.Id] = session.ChatId.Changed:Connect(function(id: string?)
		if id ~= nil and waiting[session.Id] then
			waiting[session.Id]:Disconnect()
			waiting[session.Id] = nil
			fn()
		end
	end)
end

-- A chat that ended before it had an id.
Sessions.Ended:Connect(function(session: Session, _why: string)
	early[session.Id] = nil
	retrying[session.Id] = nil
	stopped[session.Id] = nil
	given[session.Id] = nil
	heard[session.Id] = nil
	if waiting[session.Id] then
		waiting[session.Id]:Disconnect()
		waiting[session.Id] = nil
	end
end)

-- The prompts of a chat autotitle missed, from its transcript, then the
-- usual check.
local function catchUp(session: Session)
	heard[session.Id] = true
	Tasks:Spawn(function()
		local entries = Chat:Transcript(session):Await()
		local count = 0
		for _, entry in entries or {} do
			if entry.Type == "user" then
				count += 1
			end
		end
		if count > 0 and titles.get(session) == nil then
			early[session.Id] = (early[session.Id] or 0) + count
		end
		retitle(session)
	end)
end

-- The first title, and the every-N-prompts check, after a turn.
Sessions.TurnEnded:Connect(function(session: Session, _result: TurnResult)
	withChatId(session, function()
		if not heard[session.Id] and titles.get(session) == nil then
			catchUp(session)
			return
		end
		retitle(session)
	end)
end)

-- A thread autotitle never heard from, caught up once it is between
-- turns and has an id. Whether there is nothing left to wait for: it was
-- heard, holds a state from before, ended, or was caught up now.
local function catchUpWhenReady(session: Session): boolean
	if heard[session.Id] or session.State:Get() == "ended" then
		return true
	end
	if session.ChatId:Get() == nil then
		return false
	end
	if titles.get(session) ~= nil then
		return true
	end
	local state = session.State:Get()
	if state ~= "idle" and state ~= "dormant" then
		return false
	end
	catchUp(session)
	return true
end

-- Threads open as autotitle loads. H7 loads it on a thread's first
-- message, and a fast turn can end (and the chat get its id) before it
-- listens: neither UserSent nor TurnEnded reaches it then. Each is caught
-- up now, or as soon as it has an id and its turn is over, unless a
-- signal reached autotitle first.
for _, session in Sessions.All:Get() do
	if not catchUpWhenReady(session) then
		local conns: { Connection } = {}
		local function check()
			if catchUpWhenReady(session) then
				for _, conn in conns do
					conn:Disconnect()
				end
				table.clear(conns)
			end
		end
		table.insert(conns, session.State.Changed:Connect(check))
		table.insert(conns, session.ChatId.Changed:Connect(check))
	end
end

-- The every-N-minutes check.
Tasks:Every(60000, function()
	if everyMinutes:Get() <= 0 then
		return
	end
	for _, session in Sessions.All:Get() do
		if session.State:Get() == "idle" then
			retitle(session)
		end
	end
end)
