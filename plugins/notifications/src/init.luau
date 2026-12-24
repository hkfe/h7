--!strict
-- notifications: an OS notification when a thread needs you, when it
-- finishes a long turn while you are not looking at it, when it fails,
-- and when the usage limit comes near or resets.
--
-- An approval or a question is announced when it still waits after
-- needs_you_after_s, unless a window showed it and someone looks at that
-- window now. A finished or failed turn is announced when no window shows
-- the thread to someone ("looking": a window is on it, it has the focus
-- and had a key or click in the last two minutes). Notes about one thread
-- are at most one every 10 seconds, except that an approval or a question
-- always gets through.
--
-- A note names the thread only by the name you gave it, else its folder,
-- and says what happened ("Allow Bash?"), never what was typed or written,
-- unless previews = true. Nothing is sent in quiet hours.

local Notify = h7:GetService("Notify")
local Sessions = h7:GetService("Sessions")
local Approvals = h7:GetService("Approvals")
local Windows = h7:GetService("Windows")
local Settings = h7:GetService("Settings")
local Tasks = h7:GetService("Tasks")
local Text = require("./text")

-- Notes about one thread, at most one per this many milliseconds.
local GAP_MS = 10000
-- A window with no key or click for this long is not looked at.
local IDLE_MS = 120000
-- The usage share that gets a note.
local NEAR_LIMIT = 0.95
-- The tool a question comes as.
local QUESTION = "AskUserQuestion"

local needsYou = Settings:Bool("needs_you")
local needsYouAfter = Settings:Number("needs_you_after_s")
local finished = Settings:Bool("finished")
local finishedAfter = Settings:Number("finished_after_s")
local errors = Settings:Bool("errors")
local limits = Settings:Bool("limits")
local quietHours = Settings:String("quiet_hours")
local whenLooking = Settings:Bool("when_looking")
local previews = Settings:Bool("previews")

-- When each thread's turn started, by id: claude stopping then is an
-- error, and the start times a turn that reports no duration.
local busy: { [string]: number } = {}
-- The last error or warning in each thread's turn.
local lastError: { [string]: string } = {}
-- When each tag last got a note.
local lastNote: { [string]: number } = {}

local function quiet(): boolean
	local t = os.date("*t", Tasks:Now() // 1000)
	return Text.quietAt(quietHours:Get(), t.hour * 60 + t.min)
end

-- The thread's name: the one you gave it, else (with previews) its title,
-- else its folder.
local function threadName(session: Session): string
	local name = session.Name:Get()
	if name and name ~= "" then
		return Text.firstLine(name, 60)
	end
	local title = session.Title:Get()
	if previews:Get() and title ~= "" then
		return Text.firstLine(title, 60)
	end
	if session.Cwd ~= "" then
		return Text.firstLine(Text.folder(session.Cwd), 60)
	end
	return "A thread"
end

-- Whether a window shows the thread to someone.
local function looking(session: Session): boolean
	for _, w in Windows:Showing(session) do
		if w.Open:Get() and w.Focused:Get() and w.IdleMs:Get() < IDLE_MS then
			return true
		end
	end
	return false
end

local function send(tag: string, note: { Title: string, Body: string, Urgency: string, Session: Session? })
	if quiet() then
		return
	end
	local critical = note.Urgency == "critical"
	-- Whoever looks sees a finished or failed turn: only those check.
	if not critical and note.Session and not whenLooking:Get() and looking(note.Session) then
		return
	end
	local now = Tasks:Now()
	-- An approval or a question always gets through; others wait their gap.
	local last = lastNote[tag]
	if not critical and last and now - last < GAP_MS then
		return
	end
	local ok = Notify:Send({
		Title = Text.cut(note.Title, 100),
		Body = Text.cut(note.Body, 300),
		Tag = "h7-" .. tag,
		Urgency = note.Urgency :: any,
		Session = note.Session,
	})
	if ok then
		lastNote[tag] = now
	end
end

-- What a tool call wants: the tool, and with previews what it works on.
local function wants(tool: ToolCall): string
	local name = Text.firstLine(tool.Name, 40)
	if previews:Get() and tool.Target ~= "" then
		return name .. ": " .. Text.firstLine(tool.Target, 160)
	end
	return name
end

local function stillPending(id: string): PendingApproval?
	for _, p in Approvals.Pending:Get() do
		if p.Id == id then
			return p
		end
	end
	return nil
end

local function needs(p: PendingApproval)
	local session = p.Session
	local title, body
	if p.Tool.Name == QUESTION then
		title = threadName(session) .. " has a question"
		body = "Claude asks you something"
		local input = p.Tool.Input
		local first = if type(input) == "table" and type(input.questions) == "table" then input.questions[1] else nil
		if previews:Get() and type(first) == "table" and type(first.question) == "string" then
			body = Text.firstLine(first.question, 200)
		end
	else
		title = threadName(session) .. " needs you"
		body = "Allow " .. wants(p.Tool) .. "?"
	end
	send(session.Id, { Title = title, Body = body, Urgency = "critical", Session = session })
end

Approvals.Requested:Connect(function(p: PendingApproval)
	if not needsYou:Get() then
		return
	end
	local after = math.max(needsYouAfter:Get(), 0) * 1000
	Tasks:Delay(after, function()
		local now = stillPending(p.Id)
		if now == nil then
			return
		end
		-- Seen on screen, and still looked at: whoever looks answers.
		if now.Seen and looking(now.Session) then
			return
		end
		needs(now)
	end)
end)

Sessions.TurnStarted:Connect(function(session: Session)
	busy[session.Id] = Tasks:Now()
	lastError[session.Id] = nil
end)

-- Only an error or warning names why a turn failed. Today core sends
-- every notice as "info" (its Notice event has no level yet), so a failed
-- turn says "The turn ended with an error" even with previews.
Sessions.Notice:Connect(function(session: Session, notice: SessionNotice)
	if notice.Level == "error" or notice.Level == "warn" then
		lastError[session.Id] = notice.Text
	end
end)

Sessions.TurnEnded:Connect(function(session: Session, result: TurnResult)
	local id = session.Id
	local started = busy[id]
	local why = lastError[id]
	busy[id] = nil
	lastError[id] = nil
	-- You stopped it: nothing to tell.
	if result.Interrupted then
		return
	end
	if result.IsError then
		if errors:Get() then
			local body = if previews:Get() and why then Text.firstLine(why, 200) else "The turn ended with an error"
			send(id, { Title = threadName(session) .. " failed", Body = body, Urgency = "normal", Session = session })
		end
		return
	end
	if not finished:Get() then
		return
	end
	-- Some backends report no duration: then the time since it started.
	local took = result.DurationMs or 0
	if took <= 0 and started then
		took = Tasks:Now() - started
	end
	if took > finishedAfter:Get() * 1000 then
		local body = "Done after " .. Text.took(took)
		if previews:Get() and result.LastText and result.LastText ~= "" then
			body ..= ": " .. Text.firstLine(result.LastText, 200)
		end
		send(id, { Title = threadName(session) .. " finished", Body = body, Urgency = "normal", Session = session })
	end
end)

-- Claude stopped in the middle of a turn, outside a close.
Sessions.Ended:Connect(function(session: Session, reason: string)
	local id = session.Id
	local wasBusy = busy[id] ~= nil
	busy[id] = nil
	-- You closed it, busy or not: nothing went wrong.
	if reason == "closed" then
		return
	end
	if errors:Get() and wasBusy then
		local body = if previews:Get() then Text.firstLine(reason, 200) else "Claude stopped mid-turn"
		send(id, { Title = threadName(session) .. " stopped", Body = body, Urgency = "normal", Session = session })
	end
end)

Sessions.Closed:Connect(function(session: Session)
	busy[session.Id] = nil
	lastError[session.Id] = nil
	lastNote[session.Id] = nil
end)

-- The usage limits: the highest share of each window across threads, and
-- which threads are limited now (by id).
local usage = h7.Root:Computed(function(use)
	local out = { Session = 0, Weekly = 0, Limited = {} :: { [string]: boolean } }
	for _, s in use(Sessions.All) do
		local now = use(s.Limits)
		if now then
			out.Session = math.max(out.Session, now.Session or 0)
			out.Weekly = math.max(out.Weekly, now.Weekly or 0)
			out.Limited[s.Id] = now.Limited == true
		end
	end
	return out
end)

-- A limit reset: a thread that was limited and is still open is not now.
-- A limited thread that closes resets nothing.
local function reset(was: { [string]: boolean }, now: { [string]: boolean }): boolean
	for id, limited in was do
		if limited and now[id] == false then
			return true
		end
	end
	return false
end

local before = usage:Get()
h7.Root:Observer(usage):OnChange(function()
	local now = usage:Get()
	local was = before
	before = now
	if not limits:Get() then
		return
	end
	if reset(was.Limited, now.Limited) then
		send("limits", { Title = "Usage limit reset", Body = "Your threads can run again", Urgency = "normal" })
	elseif now.Session >= NEAR_LIMIT and was.Session < NEAR_LIMIT then
		send("limits", {
			Title = "Usage at " .. math.floor(now.Session * 100) .. "%",
			Body = "of the 5-hour limit",
			Urgency = "normal",
		})
	elseif now.Weekly >= NEAR_LIMIT and was.Weekly < NEAR_LIMIT then
		send("limits", {
			Title = "Usage at " .. math.floor(now.Weekly * 100) .. "%",
			Body = "of the weekly limit",
			Urgency = "normal",
		})
	end
end)
