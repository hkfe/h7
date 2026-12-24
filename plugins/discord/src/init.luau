--!strict
-- discord: what you do in H7, on your Discord profile (Rich Presence).
--
-- One card for the whole machine, from every thread H7 holds: the one
-- waiting for you, else a working one, else the one a window shows.
--
--   Coding with Claude            (or "Working on <name · folder>")
--   Running Bash · 2 agents       ("Waiting for you", "Working", "Idle")
--   00:42 elapsed                 (since that state began)
--
-- The card is one Computed over the threads and the windows; an Observer
-- sends it. H7 sends at most one update every 4 s (the latest), retries
-- quietly every 30 s while Discord is not running, and clears the card
-- when H7 exits. The connection's state goes to the plugin's log.

local Sessions = h7:GetService("Sessions")
local Windows = h7:GetService("Windows")
local Settings = h7:GetService("Settings")
local Presence = h7:GetService("Presence")
local Log = h7:GetService("Log")
local Card = require("./card")

local showTitle = Settings:Bool("show_title")
local showFolder = Settings:Bool("show_folder")
local showAction = Settings:Bool("show_action")
local showModel = Settings:Bool("show_model")
local modelImages = Settings:List("model_images")
local clientId = Settings:MaybeString("client_id")

-- The tool call under way in each thread, by thread id: the one value
-- Sessions has no field for (Session.Action is text, made for display).
local tools = h7.Root:Value({} :: { [string]: ToolCall })

local function setTool(id: string, call: ToolCall?)
	local now = table.clone(tools:Get())
	now[id] = call
	tools:Set(now)
end

Sessions.ToolCalled:Connect(function(session: Session, call: ToolCall)
	-- A subagent's calls are not the thread's own.
	if call.AgentId == nil then
		setTool(session.Id, call)
	end
end)
-- The call is done: the card says "Working" while Claude thinks or writes.
Sessions.ToolFinished:Connect(function(session: Session, call: ToolCall)
	local now = tools:Get()[session.Id]
	if now and now.Id == call.Id then
		setTool(session.Id, nil)
	end
end)
-- A new turn, an ended one, a crash or a close: no call is under way.
local function forget(session: Session)
	if tools:Get()[session.Id] then
		setTool(session.Id, nil)
	end
end
Sessions.TurnStarted:Connect(forget)
Sessions.TurnEnded:Connect(forget)
Sessions.Ended:Connect(forget)
Sessions.Closed:Connect(forget)

local activity = h7.Root:Computed(function(use)
	local threads: { Card.Thread } = {}
	local calls = use(tools)
	for _, s in use(Sessions.All) do
		local state = use(s.State)
		local call = if state == "busy" then calls[s.Id] else nil
		table.insert(threads, {
			Id = s.Id,
			State = state,
			Windows = use(s.Windows),
			SinceMs = use(s.SinceMs),
			Cwd = s.Cwd,
			Name = use(s.Name),
			Model = use(s.Model),
			Tool = if call
				then { Name = call.Name, Kind = call.Kind, Verb = call.Verb, Target = call.Target }
				else nil,
		})
	end
	-- With no window open, only a thread at work keeps the card.
	if #use(Windows.All) == 0 then
		for _, t in threads do
			t.Windows = 0
		end
	end
	return Card.activity(threads, {
		ShowTitle = use(showTitle),
		ShowFolder = use(showFolder),
		ShowAction = use(showAction),
		ShowModel = use(showModel),
		ModelImages = use(modelImages),
	})
end)

-- Your own Discord app, if you set one; else H7's.
local appId = h7.Root:Computed(function(use)
	return Card.appId(use(clientId))
end)

local connection: PresenceConnection? = nil

local function send()
	if connection == nil then
		return
	end
	local now = activity:Get()
	if now == nil then
		connection:Clear()
	else
		connection:Set(now)
	end
end

-- The connection's state, logged once per change: Discord not running
-- (it retries), a setup problem (Detail says which), or connected.
local function report(status: PresenceStatus)
	if status.State == "connecting" then
		Log:Info("Discord is not running; retrying", { detail = status.Detail })
	elseif status.State == "unavailable" then
		local why = if status.Detail ~= "" then status.Detail else "this H7 has no Discord support"
		Log:Warn("discord cannot connect: " .. why)
	elseif status.State == "connected" then
		Log:Info("connected to discord")
	end
end

-- Stops watching the current connection's Status.
local unwatch: (() -> ())? = nil

local function connect()
	if unwatch then
		unwatch()
		unwatch = nil
	end
	if connection then
		connection:Remove()
	end
	local conn = Presence:Connect({ Provider = "discord", AppId = appId:Get() })
	connection = conn
	local last: string? = nil
	unwatch = h7.Root:Observer(conn.Status):OnBind(function()
		if connection ~= conn then
			return
		end
		local status = conn.Status:Get()
		if status.State ~= last then
			last = status.State
			report(status)
		end
	end)
	send()
end

h7.Root:Observer(appId):OnBind(connect)
h7.Root:Observer(activity):OnChange(send)
h7.Root:Cleanup(function()
	if connection then
		connection:Remove()
		connection = nil
	end
end)
