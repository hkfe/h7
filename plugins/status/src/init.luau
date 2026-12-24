--!strict
-- The status line's right side:
--
--   opus 5.5 high · ────── 21% · $1.84 · 2/14 tasks  ctrl+t · ◎ goal · 5h 82% · ▤ 2 queued   │   ⠹ 9 running · 2 waiting  ctrl+b
--
-- the model and the effort, how full the context is, the chat's cost, the
-- todo list's progress, the /goal (then `✓ goal met` for done_seconds),
-- the 5-hour usage window from 80% (or `limited · resets 14:05`), the
-- messages queued for after the turn, and the subagents running or
-- waiting now; then, for done_seconds, `✓ 15 done` for that batch. Parts
-- with nothing to say are left out.
--
-- It is one Computed over the window's thread: no event handlers. Timers
-- draw the line again when a `done` or `goal met` part starts to fade and
-- when it goes. The key hints follow config.toml [keys]; an unbound action
-- (or no agents plugin) has none.

local UI = h7:GetService("UI")
local Settings = h7:GetService("Settings")
local Tasks = h7:GetService("Tasks")
local Input = h7:GetService("Input")
local Backends = h7:GetService("Backends")
local Agents = h7:GetService("Agents")
local Parts = require("./parts")

local doneSeconds = Settings:Number("done_seconds")

-- Bumped when a timed part should fade or go, so the line draws again.
local tick = h7.Root:Value(0)
-- The moments a timer is set for.
local timed: { [number]: boolean } = {}

-- motion's fade_out (tokens.normal). The TUI runs a fade from when the
-- span first shows, so a part gets it only for its last FADE_MS.
local FADE_MS = 240

local function text(t: string, color: Token, more: { Bold: boolean?, Anim: Preset? }?): Node
	return UI.Text({
		Text = t,
		Color = color,
		Bold = if more then more.Bold else nil,
		Anim = if more then more.Anim else nil,
	})
end

-- Draw the line again at `at` (Unix ms).
local function wakeAt(at: number)
	if timed[at] then
		return
	end
	timed[at] = true
	Tasks:Delay(math.max(0, at - Tasks:Now()), function()
		timed[at] = nil
		tick:Set(tick:Get() + 1)
	end)
end

-- A part shown until `endsAt`: whether it shows now, and the fade_out it
-- wears in its last FADE_MS.
local function timedPart(endsAt: number): (boolean, Preset?)
	local phase = Parts.phase(Tasks:Now(), endsAt, FADE_MS)
	if phase == "gone" then
		return false, nil
	elseif phase == "shown" then
		wakeAt(endsAt - FADE_MS)
	end
	wakeAt(endsAt)
	return true, if phase == "fading" then "fade_out" else nil
end

local function doneMs(use: Use): number
	return math.max(0, use(doneSeconds) or 4) * 1000
end

local function model(use: Use, session: Session): { Node }?
	local id = use(session.Model)
	if not id or id == "" then
		return nil
	end
	local label = Backends:ModelLabel(session.Backend, id)
	if label == "" then
		return nil
	end
	local out = { text(label, "t2") }
	local effort = use(session.Effort)
	if effort then
		table.insert(out, text(" " .. effort, "t3"))
	end
	return out
end

local function context(use: Use, session: Session): { Node }?
	local now = use(session.Context)
	local percent = Parts.percent(now.Used, now.Window)
	if percent then
		local on = Parts.meterOn(percent, 6)
		return {
			text(string.rep("─", on), "meter_on"),
			text(string.rep("─", 6 - on), "meter_off"),
			text(" " .. percent .. "%", "t2"),
		}
	elseif (now.Used or 0) > 0 then
		-- A reopened chat: its files say how much, not of how much.
		return { text(Parts.tokens(now.Used) .. " context", "t2") }
	end
	return nil
end

local function cost(use: Use, session: Session): { Node }?
	local usd = use(session.CostUsd)
	return if usd > 0 then { text(string.format("$%.2f", usd), "t2") } else nil
end

-- The agents plugin's actions the hints name.
type Keys = { threads: ReadValue<{ string }>, plan: ReadValue<{ string }> }

-- "  ctrl+b": the first key bound to an action, or nothing.
local function hint(use: Use, keys: ReadValue<{ string }>): Node?
	local key = use(keys)[1]
	return if key then text("  " .. key, "t3") else nil
end

local function todos(use: Use, session: Session, keys: Keys): { Node }?
	local list = use(session.Todos)
	if #list == 0 then
		return nil
	end
	local done = 0
	for _, todo in list do
		if todo.Status == "completed" then
			done += 1
		end
	end
	local out = { text(done .. "/" .. #list, "t1"), text(" tasks", "t2") }
	local key = hint(use, keys.plan)
	if key then
		table.insert(out, key)
	end
	return out
end

-- `◎ goal` while a /goal is on; `✓ goal met` for done_seconds after.
local function goal(use: Use, session: Session): { Node }?
	local now = use(session.Goal)
	if not now then
		return nil
	end
	if now.State == "set" or now.State == "unmet" then
		return { text("◎", "accent"), text(" goal", "t2") }
	elseif now.State ~= "met" then
		return nil
	end
	local shown, anim = timedPart(now.AtMs + doneMs(use))
	if not shown then
		return nil
	end
	return { text("✓", "ok", { Anim = anim }), text(" goal met", "t2", { Anim = anim }) }
end

local function limits(use: Use, session: Session): { Node }?
	local now = use(session.Limits)
	if not now then
		return nil
	end
	if now.Limited then
		if now.ResetsAtMs then
			return {
				text("limited · resets ", "warn"),
				UI.Time({ AtMs = now.ResetsAtMs, Format = "clock", Color = "warn" }),
			}
		end
		return { text("limited", "warn") }
	end
	local shown, high = Parts.limit(now.Session)
	if not shown then
		return nil
	end
	return { text(shown, if high then "warn" else "t2") }
end

local function queued(use: Use, session: Session): { Node }?
	local n = #use(session.Queued)
	return if n > 0 then { text("▤ " .. n .. " queued", "t2") } else nil
end

-- `⠹ 3 running · 1 waiting  ctrl+b` while any runs or waits; then `✓ 15
-- done` for done_seconds after the batch, fading at the end, with the fade
-- it wears (for the bar before it); then nothing.
local function agents(use: Use, session: Session, keys: Keys): ({ Node }?, Preset?)
	local list = use(Agents:For(session))
	local running, waiting = 0, 0
	local now: { Parts.AgentNow } = {}
	for _, agent in list do
		local state = use(agent.State)
		if state == "running" then
			running += 1
		elseif state == "waiting" then
			waiting += 1
		end
		table.insert(now, { State = state, StartedAtMs = agent.StartedAtMs, EndedAtMs = use(agent.EndedAtMs) })
	end
	if running + waiting > 0 then
		local out = {
			if running > 0 then UI.Spinner({ Preset = "spinner", Color = "agent" }) else text("●", "accent"),
		}
		local first = true
		local function part(nodes: { Node })
			table.insert(out, text(if first then " " else " · ", if first then "t1" else "t4"))
			first = false
			for _, node in nodes do
				table.insert(out, node)
			end
		end
		if running > 0 then
			part({ text(tostring(running), "agent"), text(" running", "t2") })
		end
		if waiting > 0 then
			-- Agents waiting for you pulse, so they are seen.
			part({ text(tostring(waiting), "accent", { Bold = true, Anim = "pulse" }), text(" waiting", "accent") })
		end
		local key = hint(use, keys.threads)
		if key then
			table.insert(out, key)
		end
		return out, nil
	end
	local batch = Parts.lastBatch(now)
	if not batch then
		return nil, nil
	end
	local shown, fade = timedPart(batch.EndedAtMs + doneMs(use))
	if not shown then
		return nil, nil
	end
	local out = {
		text("✓", "ok", { Anim = fade or "twinkle" }),
		text(" " .. batch.Done .. " done", "t2", { Anim = fade }),
	}
	if batch.Failed > 0 then
		table.insert(out, text(" · ", "t4", { Anim = fade }))
		table.insert(out, text(batch.Failed .. " failed", "err", { Anim = fade }))
	end
	return out, fade
end

UI:Segment({
	Id = "status",
	Bar = "status",
	Render = function(scope: Scope, win: Window): Rendered
		local keys: Keys = {
			threads = Input:KeysFor("agents.threads", win),
			plan = Input:KeysFor("agents.plan", win),
		}
		return scope:Computed(function(use: Use): Node?
			use(tick)
			local session = use(win.Session)
			if not session then
				return nil
			end
			local parts: { { Node } } = {}
			for _, part in
				{
					model(use, session) or false,
					context(use, session) or false,
					cost(use, session) or false,
					todos(use, session, keys) or false,
					goal(use, session) or false,
					limits(use, session) or false,
					queued(use, session) or false,
				} :: { { Node } | false }
			do
				if part then
					table.insert(parts, part)
				end
			end
			local out: { Node } = {}
			for i, part in parts do
				if i > 1 then
					table.insert(out, text(" · ", "t4"))
				end
				for _, node in part do
					table.insert(out, node)
				end
			end
			local busy, fade = agents(use, session, keys)
			if busy then
				if #out > 0 then
					-- It fades with the batch's result, so none of it is left behind.
					table.insert(out, text("   │   ", "t4", { Anim = fade }))
				end
				for _, node in busy do
					table.insert(out, node)
				end
			end
			if #out == 0 then
				return nil
			end
			return UI.Row({ Gap = 0, Children = out })
		end)
	end,
})
