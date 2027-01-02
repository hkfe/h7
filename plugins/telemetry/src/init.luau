--!strict
-- telemetry: with the person's yes, an anonymous count of the tokens H7
-- processes, for the "tokens processed using H7" figure on h7.adam.lol.
--
-- Nothing is sent before an explicit yes:
--
--   share_tokens on, no answer yet   once H7 has used tokens, a screen asks
--                                    "Share an anonymous count...?" with Yes
--                                    and No (also /telemetry yes, /telemetry
--                                    no). Unanswered, it asks again at most
--                                    once a day, and sends nothing.
--   yes                              a new random install id, and the count
--                                    starts from the total at the yes: the
--                                    time before it is never sent. Once an
--                                    hour, the tokens since the last send.
--   no                               kept; never asked again until the
--                                    person turns share_tokens off and on.
--   share_tokens off                 nothing is sent, and the id, the answer
--                                    and the count are forgotten. On again
--                                    asks again, with a new id if yes.
--
-- What one send holds (Count.body): schema, install_id, tokens, version.
-- A failed send waits 5 minutes, then twice as long each time, up to a
-- day; the tokens wait with it (at most Count.MAX_TOKENS per send).
--
-- Plugin reports (plugin API v3 17.6) are separate, for plugin authors:
--
--   plugin_reports off (the default)  nothing is counted or sent.
--   plugin_reports on                 H7 counts what registry plugins do
--                                     wrong. A day later, then once a day,
--                                     this plugin reads the batch
--                                     (Plugins:Reports; H7 asks the person
--                                     the first time) and sends it to
--                                     /api/plugin-reports with its own
--                                     random id, never the token id. The
--                                     due time and an unsent batch are kept
--                                     in Storage, so a restart does not
--                                     put a report off.
--   plugin_reports off again          the id, the due time and anything
--                                     unsent are forgotten, and H7 drops
--                                     its counts.
--
-- What one batch holds (Reports.body): counts, error codes, plugin file
-- lines, function names, tools and hook points. No text, paths, settings
-- or threads.

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Settings = h7:GetService("Settings")
local Storage = h7:GetService("Storage")
local Usage = h7:GetService("Usage")
local Net = h7:GetService("Net")
local Plugins = h7:GetService("Plugins")
local Count = require("./count")
local Sender = require("./sender")

local share = Settings:Bool("share_tokens")
local endpoint = Settings:String("endpoint")
local shareReports = Settings:Bool("plugin_reports")
local reportsEndpoint = Settings:String("reports_endpoint")

local QUESTION = "Share an anonymous count of tokens H7 processes? Only a random install id, "
	.. "the token count and the H7 version are sent. Nothing about your work."
local ASK = "ask"
local TICK_MS = 60000

-- Storage keys.
local K_CONSENT = "consent" -- "yes" or "no"
local K_ID = "install_id"
local K_SENT = "sent" -- the total at the last send (or at the yes)
local K_ASKED = "asked_ms" -- when the question last went up

type State = {
	loaded: boolean,
	consent: string?,
	id: string?,
	sent: number?,
	asked: number?,
	-- In memory only: a restart sends at the next tick.
	failures: number,
	nextAt: number,
	busy: boolean,
	-- Raised by every reset: a send that started before it is not recorded.
	epoch: number,
}

local state: State = {
	loaded = false,
	failures = 0,
	nextAt = 0,
	busy = false,
	epoch = 0,
}

local function text(b: any): string?
	if b == nil then
		return nil
	elseif typeof(b) == "buffer" then
		return buffer.tostring(b)
	end
	return tostring(b)
end

local function read(key: string): string?
	local value, err = Storage:Get(key):Await()
	if err then
		return nil
	end
	return text(value)
end

local function write(key: string, value: string)
	Storage:Set(key, buffer.fromstring(value)):Await()
end

local function forget(key: string)
	Storage:Remove(key):Await()
end

local function load()
	if state.loaded then
		return
	end
	state.consent = read(K_CONSENT)
	local id = read(K_ID)
	state.id = if Count.isId(id) then id else nil
	state.sent = tonumber(read(K_SENT) or "")
	state.asked = tonumber(read(K_ASKED) or "")
	state.loaded = true
end

--- The total tokens of H7's threads, or nil when it cannot be read.
local function total(): number?
	local rows, err = Usage:Days(nil):Await()
	if err or rows == nil then
		return nil
	end
	return Count.total(rows)
end

local function newId(): string
	return Count.newId(function()
		return math.random(0, 15)
	end)
end

local function hideQuestion()
	UI:Unmount(ASK)
end

local answerYes: () -> ()
local answerNo: () -> ()

local function showQuestion()
	UI:Mount({
		Id = ASK,
		Slot = "screen",
		Show = "idle",
		Title = "Share a token count?",
		Render = function()
			return UI.Stack({
				Children = {
					UI.Text({ Text = QUESTION }),
					UI.Text({
						Text = "Turn it off at any time: /plugin settings telemetry, Share an anonymous token count.",
						Tone = "dim",
					}),
					UI.Text({
						Text = "Error reports for plugin authors are a separate setting, off until you turn it on there.",
						Tone = "dim",
					}),
					UI.Row({
						Children = {
							UI.Button({ Text = "Yes", OnPress = answerYes }),
							UI.Button({ Text = "No", OnPress = answerNo }),
						},
					}),
				},
			})
		end,
	})
end

--- Forgets everything: the answer, the id, the count and the last ask.
local function reset()
	state.epoch += 1
	state.consent = nil
	state.id = nil
	state.sent = nil
	state.asked = nil
	state.failures = 0
	state.nextAt = 0
	hideQuestion()
	forget(K_CONSENT)
	forget(K_ID)
	forget(K_SENT)
	forget(K_ASKED)
end

local function yes()
	load()
	if not share:Get() then
		return
	end
	state.epoch += 1
	hideQuestion()
	state.consent = "yes"
	state.id = newId()
	state.failures = 0
	state.nextAt = Tasks:Now() + Count.HOUR_MS
	-- Only what comes after the yes counts. When the total cannot be read
	-- now, the first tick that can read it sets the mark and sends nothing.
	state.sent = total()
	write(K_CONSENT, "yes")
	write(K_ID, state.id :: string)
	if state.sent then
		write(K_SENT, string.format("%d", state.sent :: number))
	else
		forget(K_SENT)
	end
end

local function no()
	load()
	state.epoch += 1
	hideQuestion()
	state.consent = "no"
	state.id = nil
	state.sent = nil
	write(K_CONSENT, "no")
	forget(K_ID)
	forget(K_SENT)
end

answerYes = function()
	Tasks:Spawn(yes)
end
answerNo = function()
	Tasks:Spawn(no)
end

local function failed()
	state.failures += 1
	state.nextAt = Tasks:Now() + Count.backoff(state.failures)
end

local function send()
	local now = Tasks:Now()
	if now < state.nextAt then
		return
	end
	local t = total()
	if t == nil then
		failed()
		return
	end
	if state.sent == nil then
		state.sent = t
		write(K_SENT, string.format("%d", t))
		state.nextAt = now + Count.HOUR_MS
		return
	end
	local plan = Count.plan(t, state.sent :: number)
	if plan.tokens <= 0 then
		if plan.mark ~= state.sent then
			state.sent = plan.mark
			write(K_SENT, string.format("%d", plan.mark))
		end
		state.nextAt = now + Count.HOUR_MS
		return
	end
	local epoch = state.epoch
	local body = Count.body(state.id :: string, plan.tokens, h7:About().Version)
	local res, err = Net:Request({
		Url = endpoint:Get(),
		Method = "POST",
		Headers = { ["Content-Type"] = "application/json" },
		Body = body,
		TimeoutMs = 15000,
		MaxBytes = 4096,
	}):Await()
	if epoch ~= state.epoch then
		-- Turned off, answered or reset while it was sent: keep nothing.
		return
	end
	if err or res == nil then
		failed()
		return
	end
	local status = res.Status
	if status >= 200 and status < 300 then
		state.sent = plan.mark
		write(K_SENT, string.format("%d", plan.mark))
		state.failures = 0
		state.nextAt = now + Count.HOUR_MS
	elseif status == 400 or status == 413 or status == 422 then
		-- The counter refuses this count for good: drop it instead of
		-- sending it again every hour.
		state.sent = plan.mark
		write(K_SENT, string.format("%d", plan.mark))
		state.failures = 0
		state.nextAt = now + Count.HOUR_MS
	else
		failed()
	end
end

local function tick()
	if state.busy then
		return
	end
	state.busy = true
	local ok = pcall(function()
		load()
		if not share:Get() or state.consent == "no" then
			return
		end
		if state.consent == "yes" and state.id then
			send()
			return
		end
		-- No answer yet: ask once there is something to share, at most
		-- once a day. Nothing is sent.
		local now = Tasks:Now()
		if state.asked and now - (state.asked :: number) < Count.DAY_MS then
			return
		end
		local t = total()
		if t == nil or t <= 0 then
			return
		end
		state.asked = now
		write(K_ASKED, string.format("%d", now))
		showQuestion()
	end)
	state.busy = false
	if not ok then
		failed()
	end
end

-- Plugin reports: when they are read and sent is in ./sender.
local reports = Sender.new({
	now = function(): number
		return Tasks:Now()
	end,
	read = read,
	write = write,
	forget = forget,
	newId = newId,
	fetch = function(): (any, string?)
		local batch, err = Plugins:Reports():Await()
		if err or batch == nil then
			return nil, if type(err) == "table" then err.code else nil
		end
		return batch, nil
	end,
	post = function(body: string): number?
		local res, err = Net:Request({
			Url = reportsEndpoint:Get(),
			Method = "POST",
			Headers = { ["Content-Type"] = "application/json" },
			Body = body,
			TimeoutMs = 15000,
			MaxBytes = 4096,
		}):Await()
		if err or res == nil then
			return nil
		end
		return res.Status
	end,
})
local reportsBusy = false

local function reportsTick()
	if reportsBusy then
		return
	end
	reportsBusy = true
	local ok = pcall(function()
		if shareReports:Get() then
			Sender.tick(reports)
		end
	end)
	reportsBusy = false
	if not ok then
		Sender.failed(reports)
	end
end

Settings.Changed:Connect(function(key: string)
	if key == "plugin_reports" then
		-- Off forgets the id and anything unsent; on again starts anew.
		Tasks:Spawn(function()
			Sender.reset(reports)
		end)
		return
	end
	if key ~= "share_tokens" then
		return
	end
	-- Off forgets the answer and the id; on again starts from nothing, so
	-- it asks again and a yes makes a new id.
	Tasks:Spawn(reset)
end)

Input:Command("telemetry", function(inv)
	local arg = string.lower(string.match(inv.Args or "", "^%s*(.-)%s*$") or "")
	if arg == "yes" then
		Tasks:Spawn(yes)
		return
	elseif arg == "no" then
		Tasks:Spawn(no)
		return
	end
	Tasks:Spawn(function()
		load()
		local says: string
		if not share:Get() then
			says = "Token sharing is off. Nothing is sent."
		elseif state.consent == "yes" then
			says = "Token sharing is on: once an hour, a random install id, the tokens processed since the "
				.. "last send, the H7 version and a format number. Turn it off in /plugin settings telemetry."
		elseif state.consent == "no" then
			says = "You said no: nothing is sent. Turn the setting off and on to be asked again."
		else
			says = "Not asked yet: nothing is sent until you say yes (/telemetry yes)."
		end
		UI:Notify(says, { TtlMs = 10000, Group = "telemetry" })
	end)
end)

Tasks:Every(TICK_MS, function()
	Tasks:Spawn(tick)
	Tasks:Spawn(reportsTick)
end)
