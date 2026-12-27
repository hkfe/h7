--!strict
-- usage: /usage [days] shows tokens and costs for the last 30 days by
-- default, on a screen with tabs:
--
--   Day, Model  tokens from your stored chats (History:Usage), with costs
--               from list prices in prices.luau ("est.", "?" for none)
--   Thread      what the backend reported for each turn, recorded while
--               this plugin runs; Enter shows a thread's last 50 turns
--   Plugins     model calls plugins made (History:PluginUsage)
--   Limits      the 5-hour and weekly windows of your plan, with resets
--
-- Days are UTC. tab: next tab · enter: a thread's turns · r: read again ·
-- esc: back, then close.

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local History = h7:GetService("History")
local Sessions = h7:GetService("Sessions")
local Storage = h7:GetService("Storage")
local Tasks = h7:GetService("Tasks")
local Backends = h7:GetService("Backends")
local Report = require("./report")

type Group = Report.Group

local DAY_MS = 86400000
local DEFAULT_DAYS = 30
local MAX_DAYS = 3650
local RECENT = 50
local MAX_CHATS = 300

------------------------------------------------------------------------
-- Turn costs, per thread

--- One turn as the thread view lists it.
type Turn = {
	id: string,
	at_ms: number,
	cost: number,
	ms: number,
	model: string,
	tokens: number,
}

--- A thread's totals and its last RECENT turns (store "turns").
type Totals = {
	cost: number,
	turns: number,
	tokens: number,
	first_ms: number,
	last_ms: number,
	recent: { Turn },
}

--- Each recorded thread's name and last turn (store "chats"), so the thread
--- view can list them.
type Entry = { name: string, last_ms: number }

local turns = Storage:GetRecord<<Totals>>("turns")
local chats = Storage:GetStore<<Entry>>("chats")

-- What 0.4 kept, taken in once: v1's store held "chat/<chat>" with the
-- thread's name, totals by kind of token and its last turns. Storage hands
-- it to the v1 store at version 0; each thread moves to the turns record
-- and the chats store, unless it has a turn there already, and leaves the
-- v1 store.
Storage:Migrate("v1", 0, function(old: any): any
	return old
end)
do
	local function num(v: any): number
		return if type(v) == "number" then v else 0
	end
	local v1 = Storage:GetStore<<any>>("v1")
	for _, key in v1:Keys() do
		local old = v1:Get(key)
		local chat = string.match(key, "^chat/(.+)$")
		if chat and type(old) == "table" and type(old.last_ms) == "number" then
			local recent: { Turn } = {}
			for _, t in (if type(old.recent) == "table" then old.recent else {}) do
				if type(t) == "table" and #recent < RECENT then
					table.insert(recent, {
						id = if type(t.id) == "string" then t.id else "",
						at_ms = num(t.at_ms),
						cost = num(t.cost),
						ms = num(t.ms),
						model = if type(t.model) == "string" then t.model else "?",
						tokens = num(t.input) + num(t.output) + num(t.cache),
					})
				end
			end
			local totals: Totals = {
				cost = num(old.cost),
				turns = num(old.turns),
				tokens = num(old.input) + num(old.output) + num(old.cache_read) + num(old.cache_write),
				first_ms = if type(old.first_ms) == "number" then old.first_ms else old.last_ms,
				last_ms = old.last_ms,
				recent = recent,
			}
			if chats:Get(chat) == nil and turns:Get(chat) == nil then
				local name = if type(old.name) == "string" and old.name ~= "" then old.name else chat
				if turns:Set(chat, totals) and not chats:Set(chat, { name = name, last_ms = old.last_ms }) then
					turns:Remove(chat)
				end
			end
		end
		v1:Remove(key)
	end
end

-- A thread's name now: its H7 name, else its title, else its folder.
local function nameOf(session: Session): string
	local name = session.Name:Get()
	if name and name ~= "" then
		return name
	end
	local title = session.Title:Get()
	if title ~= "" then
		return title
	end
	return string.match(session.Cwd, "([^/\\]+)[/\\]*$") or session.Cwd
end

-- Forget the oldest threads, count of them, never keep's: a resumed old
-- thread is still old in "chats" until its turn is recorded.
local function dropOldest(count: number, keep: string?)
	local times: { [string]: number } = {}
	for _, key in chats:Keys() do
		local entry = chats:Get(key)
		times[key] = if entry then entry.last_ms else 0
	end
	for _, key in Report.oldest(times, count, keep) do
		chats:Remove(key)
		turns:Remove(key)
	end
end

local function record(session: Session, result: TurnResult)
	local chat = session.ChatId:Get()
	if chat == nil then
		return
	end
	local at = if result.AtMs and result.AtMs > 0 then result.AtMs else Tasks:Now()
	local turn: Turn = {
		id = result.Id,
		at_ms = at,
		cost = result.CostUsd or 0,
		ms = result.DurationMs or 0,
		model = result.Model or "?",
		tokens = (result.InputTokens or 0)
			+ (result.OutputTokens or 0)
			+ (result.CacheReadTokens or 0)
			+ (result.CacheCreationTokens or 0),
	}
	local added = false
	local function add(old: Totals?): Totals?
		local totals: Totals = old or { cost = 0, turns = 0, tokens = 0, first_ms = at, last_ms = at, recent = {} }
		-- A replayed turn counts once: its id is among the recent ones.
		for _, seen in totals.recent do
			if seen.id == turn.id then
				return old
			end
		end
		totals.cost += turn.cost
		totals.turns += 1
		totals.tokens += turn.tokens
		totals.last_ms = math.max(totals.last_ms, at)
		table.insert(totals.recent, turn)
		if #totals.recent > RECENT then
			table.remove(totals.recent, 1)
		end
		added = true
		return totals
	end
	local ok, err = turns:Update(session, add)
	if not ok and err and err.code == "h7/store_quota" then
		-- Long threads fill the quota before MAX_CHATS: make room once.
		dropOldest(50, chat)
		added = false
		ok = turns:Update(session, add)
	end
	if not ok or not added then
		return
	end
	local fresh = chats:Get(chat) == nil
	local entry: Entry = { name = nameOf(session), last_ms = at }
	if not Report.setOrMakeRoom(chats, chat, entry, function()
		dropOldest(50, chat)
	end) then
		-- Totals with no "chats" entry are never shown or cleaned up.
		if fresh then
			turns:Remove(session)
		end
		return
	end
	if fresh then
		local count = #chats:Keys()
		if count > MAX_CHATS then
			dropOldest(count - MAX_CHATS, chat)
		end
	end
end

-- Turns of new chats that ended before the chat's id reached usage, by
-- session id, and the connection that waits for the id.
local early: { [string]: { results: { TurnResult }, conn: Connection } } = {}

local function forget(session: Session)
	local held = early[session.Id]
	if held then
		early[session.Id] = nil
		held.conn:Disconnect()
	end
end

Sessions.TurnEnded:Connect(function(session: Session, result: TurnResult)
	if session.ChatId:Get() ~= nil then
		record(session, result)
		return
	end
	local held = early[session.Id]
	if held then
		table.insert(held.results, result)
		return
	end
	early[session.Id] = {
		results = { result },
		conn = session.ChatId.Changed:Connect(function(id: string?)
			local now = early[session.Id]
			if id == nil or now == nil then
				return
			end
			forget(session)
			for _, turn in now.results do
				record(session, turn)
			end
		end),
	}
end)

-- A thread that ended before its chat had an id.
Sessions.Ended:Connect(function(session: Session, _why: string)
	forget(session)
end)

-- Threads with a turn since since_ms, most costly first.
local function threads(sinceMs: number): { Group }
	local out: { Group } = {}
	for _, chat in chats:Keys() do
		local entry = chats:Get(chat)
		local totals = turns:Get(chat)
		if entry and totals and totals.last_ms >= sinceMs then
			-- A thread renamed since its last turn shows its name now.
			local session = Sessions:ByChat(chat)
			table.insert(out, {
				id = chat,
				name = if session then nameOf(session) else entry.name,
				tokens = totals.tokens,
				count = totals.turns,
				cost = totals.cost,
				estimated = false,
				partial = false,
			})
		end
	end
	table.sort(out, function(a: Group, b: Group): boolean
		if a.cost ~= b.cost then
			return (a.cost or 0) > (b.cost or 0)
		end
		return a.id < b.id
	end)
	return out
end

------------------------------------------------------------------------
-- The screens

--- What a backend said of its plan, by its id; limits is the last answer
--- while it is asked again.
type Asked = { asking: boolean, limits: UsageLimits?, why: string? }

type View = {
	days: number,
	rows: Value<{ UsageRow }>,
	plugins: Value<{ PluginUsageRow }>,
	threads: Value<{ Group }>,
	tab: Value<string>,
	selected: Value<string?>,
	reading: Value<boolean>,
	limits: Value<{ [string]: Asked }>,
}

-- What each window shows, by window id.
local views: { [number]: View } = {}

local TABS: { Tab } = {
	{ Id = "day", Title = "Day" },
	{ Id = "model", Title = "Model" },
	{ Id = "thread", Title = "Thread" },
	{ Id = "plugins", Title = "Plugins" },
	{ Id = "limits", Title = "Limits" },
}
local NEXT = { day = "model", model = "thread", thread = "plugins", plugins = "limits", limits = "day" }

local COLUMNS: { Column } = {
	{ Key = "name", Min = 10, Max = 26 },
	{ Key = "bar", Min = 8, Flex = true, Drop = 2 },
	{ Key = "tokens", Min = 7, Align = "right" },
	{ Key = "cost", Min = 11, Align = "right", Drop = 1 },
}
local THREAD_COLUMNS: { Column } = {
	{ Key = "name", Min = 10, Max = 32, Flex = true },
	{ Key = "bar", Min = 8, Flex = true, Drop = 2 },
	{ Key = "turns", Min = 10, Align = "right", Drop = 3 },
	{ Key = "tokens", Min = 7, Align = "right", Drop = 1 },
	{ Key = "cost", Min = 9, Align = "right" },
}
local PLUGIN_COLUMNS: { Column } = {
	{ Key = "name", Min = 10, Max = 26, Flex = true },
	{ Key = "calls", Min = 9, Align = "right" },
	{ Key = "tokens", Min = 7, Align = "right", Drop = 1 },
	{ Key = "cost", Min = 11, Align = "right" },
}
local LIMIT_COLUMNS: { Column } = {
	{ Key = "name", Min = 7 },
	{ Key = "bar", Min = 10, Flex = true, Drop = 2 },
	{ Key = "used", Min = 4, Align = "right" },
	{ Key = "resets", Min = 12, Align = "right", Drop = 1 },
}
local TURN_COLUMNS: { Column } = {
	{ Key = "time", Min = 5, Align = "right" },
	{ Key = "model", Min = 8, Flex = true },
	{ Key = "duration", Min = 8, Align = "right", Drop = 2 },
	{ Key = "tokens", Min = 7, Align = "right", Drop = 1 },
	{ Key = "cost", Min = 10, Align = "right" },
}

local READING = "reading your chats…"

local function plural(n: number, one: string): string
	return n .. " " .. one .. (if n == 1 then "" else "s")
end

local function bar(part: number, most: number): Node
	return UI.Progress({ Progress = if most > 0 then part / most else 0 })
end

local function groupRows(groups: { Group }, measure: "tokens" | "cost", count: string?, withBar: boolean): { TableRow }
	local most = 0
	for _, g in groups do
		most = math.max(most, if measure == "cost" then g.cost or 0 else g.tokens)
	end
	local rows: { TableRow } = {}
	for _, g in groups do
		local cells: { [string]: Node | string } = {
			name = g.name,
			tokens = Report.short(g.tokens),
			cost = UI.Text({ Text = Report.money(g), Color = "t3" }),
		}
		if withBar then
			cells.bar = bar(if measure == "cost" then g.cost or 0 else g.tokens, most)
		end
		if count then
			cells[count] = plural(g.count, if count == "turns" then "turn" else "call")
		end
		table.insert(rows, { Id = g.id, Cells = cells })
	end
	return rows
end

local function resets(atMs: number?): Node
	if atMs == nil then
		return UI.Text({ Text = "" })
	end
	return UI.Row({ Gap = 1, Children = { UI.Text({ Text = "resets" }), UI.Time({ AtMs = atMs, Format = "clock" }) } })
end

-- What a backend's threads last reported, the window's own first.
local function reported(use: Use, win: Window, id: string): UsageLimits?
	local here = use(win.Session)
	local list: { Session } = if here then { here } else {}
	table.move(use(Sessions.All), 1, #use(Sessions.All), #list + 1, list)
	for _, session in list do
		if session.Backend == id then
			local limits: UsageLimits? = use(session.Limits)
			if limits then
				return limits
			end
		end
	end
	return nil
end

-- The windows of one backend's plan; prefix names it where there are more.
local function limitRows(rows: { TableRow }, id: string, prefix: string, limits: UsageLimits)
	local windows: { { string } } = { { "5-hour", "Session" }, { "weekly", "Weekly" } }
	for _, pair in windows do
		local used: number? = if pair[2] == "Session" then limits.Session else limits.Weekly
		if used ~= nil then
			local at = if pair[2] == "Session" then limits.SessionResetsAtMs else limits.WeeklyResetsAtMs
			table.insert(rows, {
				Id = id .. "/" .. pair[1],
				Cells = {
					name = prefix .. pair[1],
					bar = UI.Progress({ Progress = used }),
					used = math.floor(used * 100 + 0.5) .. "%",
					resets = resets(at),
				},
			})
		end
	end
end

local function enabled(list: { BackendInfo }): { BackendInfo }
	local on: { BackendInfo } = {}
	for _, backend in list do
		if backend.Enabled then
			table.insert(on, backend)
		end
	end
	return on
end

-- Each account by its name: they are different plans.
local function limitsBody(use: Use, view: View, win: Window): Node
	local rows: { TableRow } = {}
	local above: { Node } = {}
	local waiting = false
	local backends = enabled(use(Backends.All))
	local asked = use(view.limits)
	for _, backend in backends do
		local prefix = if #backends > 1 then backend.Name .. " · " else ""
		local answer = asked[backend.Id]
		waiting = waiting or answer == nil or answer.asking
		local limits = (answer and answer.limits) or reported(use, win, backend.Id)
		if limits then
			limitRows(rows, backend.Id, prefix, limits)
			-- The limit that blocks turns now, above the windows.
			if limits.Limited then
				table.insert(
					above,
					UI.Row({
						Gap = 1,
						Children = {
							UI.Text({ Text = prefix .. "limited ·", Color = "warn" }),
							resets(limits.ResetsAtMs),
						},
					})
				)
			end
		elseif answer and answer.why then
			table.insert(above, UI.Text({ Text = answer.why, Color = "t3" }))
		end
	end
	table.insert(
		above,
		UI.Table({
			Columns = LIMIT_COLUMNS,
			Rows = rows,
			Empty = if waiting then "asking…" else "no plan limits known: an account billed by use has none",
		})
	)
	return UI.Column({ Children = above })
end

-- The line above the tabs: the days, the tab and the sum.
local function header(use: Use, view: View, tab: string, groups: { Group }): string
	if tab == "limits" then
		return "plan limits"
	end
	local text = plural(view.days, "day") .. " · by " .. tab
	if use(view.reading) then
		text ..= " · reading"
	end
	if #groups > 0 then
		local tokens, all = Report.sum(groups)
		text ..= " · " .. Report.short(tokens) .. " tokens · " .. Report.money(all)
	end
	return text
end

local function body(use: Use, view: View, win: Window): (string, Node)
	local tab = use(view.tab)
	if tab == "limits" then
		return header(use, view, tab, {}), limitsBody(use, view, win)
	elseif tab == "plugins" then
		local groups = Report.plugins(use(view.plugins))
		return header(use, view, tab, groups),
			UI.Table({
				Columns = PLUGIN_COLUMNS,
				Rows = groupRows(groups, "tokens", "calls", false),
				Empty = if use(view.reading) then READING else "no model calls by plugins in these days",
			})
	elseif tab == "thread" then
		local groups = use(view.threads)
		return header(use, view, tab, groups),
			UI.Table({
				Columns = THREAD_COLUMNS,
				Rows = groupRows(groups, "cost", "turns", true),
				Selected = view.selected,
				Empty = "no turns recorded yet: costs are kept from now on",
			})
	end
	local groups = Report.rollup(use(view.rows), if tab == "model" then "model" else "day")
	return header(use, view, tab, groups),
		UI.Table({
			Columns = COLUMNS,
			Rows = groupRows(groups, "tokens", nil, true),
			Empty = if use(view.reading) then READING else "no replies from Claude in these days",
		})
end

local HINTS = { { "tab", "next tab" }, { "r", "read again" }, { "esc", "close" } }
local THREAD_HINTS = { { "enter", "turns" }, { "tab", "next tab" }, { "r", "read again" }, { "esc", "close" } }

-- The threads with turns in the view's days, and a row of them selected.
local function showThreads(view: View)
	local list = threads(math.max(0, Tasks:Now() - view.days * DAY_MS))
	view.threads:Set(list)
	local selected = view.selected:Get()
	local still = false
	for _, g in list do
		still = still or g.id == selected
	end
	if not still then
		view.selected:Set(if list[1] then list[1].id else nil)
	end
end

-- Asks each backend that is on how much of its plan is used, all at once.
local function askLimits(view: View)
	for _, backend in enabled(Backends.All:Get()) do
		local id = backend.Id
		local function put(answer: Asked)
			local all = table.clone(view.limits:Get())
			all[id] = answer
			view.limits:Set(all)
		end
		local before = view.limits:Get()[id]
		if not (before and before.asking) then
			put({ asking = true, limits = before and before.limits, why = nil })
			Backends:Usage(id):Then(function(limits: UsageLimits?, err: H7Error?)
				put({ asking = false, limits = limits, why = err and err.message })
			end)
		end
	end
end

-- What the last read gave, so that the screen opens with it.
local last: { days: number, rows: { UsageRow }, plugins: { PluginUsageRow } }? = nil

-- Reads the view's days. One read at a time per window.
local function read(win: Window, view: View)
	if view.reading:Get() then
		return
	end
	view.reading:Set(true)
	local since = math.max(0, Tasks:Now() - view.days * DAY_MS)
	local rows, err = History:Usage({ SinceMs = since }):Await()
	local plugins, pluginErr = History:PluginUsage({ SinceMs = since }):Await()
	view.reading:Set(false)
	local failed = err or pluginErr
	if rows == nil or plugins == nil then
		UI:Toast(win, "usage: " .. (if failed then failed.message else "no answer"), "warn")
		return
	end
	last = { days = view.days, rows = rows, plugins = plugins }
	view.rows:Set(rows)
	view.plugins:Set(plugins)
	showThreads(view)
end

local turnsScreen = UI:Screen({
	Id = "turns",
	Title = "usage · recent turns",
	Render = function(scope: Scope, _win: Window, props: any): Rendered
		local chat: string = props.chat
		local name: string = props.name
		local live = turns:Watch(chat)
		local rows = scope:Computed(function(use): { TableRow }
			local totals = use(live)
			local out: { TableRow } = {}
			local recent: { Turn } = if totals then totals.recent else {}
			for i = #recent, 1, -1 do
				local t = recent[i]
				table.insert(out, {
					Id = t.id,
					Cells = {
						time = UI.Time({ AtMs = t.at_ms, Format = "ago" }),
						model = t.model,
						duration = if t.ms < 1000 then t.ms .. "ms" else string.format("%.1fs", t.ms / 1000),
						tokens = Report.short(t.tokens),
						cost = string.format("$%.4f", t.cost),
					},
				})
			end
			return out
		end)
		local title = scope:Computed(function(use): string
			local totals = use(live)
			return name .. " · last " .. plural(if totals then #totals.recent else 0, "turn")
		end)
		return UI.Column({
			Children = {
				UI.Text({ Text = title }),
				UI.Table({ Columns = TURN_COLUMNS, Rows = rows, Empty = "no turns recorded" }),
				UI.KeyHint({ Keys = { { "esc", "back" } } }),
			},
		})
	end,
})

local screen = UI:Screen({
	Id = "usage",
	Title = "usage",
	Keys = {
		tab = {
			Desc = "next tab",
			Run = function(win: Window)
				local view = views[win.Id]
				if view then
					view.tab:Set(NEXT[view.tab:Get()] or "day")
				end
			end,
		},
		enter = {
			Desc = "a thread's turns",
			Run = function(win: Window)
				local view = views[win.Id]
				local chat = if view and view.tab:Get() == "thread" then view.selected:Get() else nil
				if view == nil or chat == nil then
					return
				end
				for _, g in view.threads:Get() do
					if g.id == chat then
						turnsScreen:Open(win, { chat = chat, name = g.name })
					end
				end
			end,
		},
		r = {
			Desc = "read again",
			Run = function(win: Window)
				local view = views[win.Id]
				if view then
					-- A key's Run cannot wait: the read is awaited in a task.
					Tasks:Spawn(function()
						read(win, view)
					end)
					if view.tab:Get() == "limits" then
						askLimits(view)
					end
				end
			end,
		},
	},
	Render = function(scope: Scope, win: Window, _props: any): Rendered
		local view = views[win.Id]
		if view == nil then
			return nil
		end
		local both = scope:Computed(function(use): { any }
			local text, node = body(use, view, win)
			return { text, node }
		end)
		return UI.Column({
			Children = {
				UI.Text({
					Text = scope:Computed(function(use): string
						return use(both)[1]
					end),
				}),
				UI.Tabs({
					Tabs = TABS,
					Selected = view.tab,
					Content = scope:Computed(function(use): Node
						return use(both)[2]
					end),
				}),
				UI.KeyHint({
					Keys = scope:Computed(function(use): { { string } }
						return if use(view.tab) == "thread" then THREAD_HINTS else HINTS
					end),
				}),
			},
		})
	end,
})

screen.Closed:Connect(function(win: Window)
	-- /usage right after esc: the close is heard once the new one is there.
	if not screen:IsOpen(win):Get() then
		views[win.Id] = nil
	end
end)

Input:Command({
	Name = "usage",
	Description = "Tokens and costs by day, model, thread and plugin, and your plan's limits: /usage [days]",
	Run = function(inv: Invocation)
		local win = inv.Window
		local text = string.match(inv.Args, "^%s*(.-)%s*$") or ""
		local days = DEFAULT_DAYS
		if text ~= "" then
			local n = tonumber(text)
			if n == nil or n < 1 or n ~= math.floor(n) then
				UI:Toast(win, "usage: give a whole number of days, e.g. /usage 7", "warn")
				return
			end
			days = math.min(n, MAX_DAYS)
		end
		local known = if last and last.days == days then last else nil
		local view: View = {
			days = days,
			rows = h7.Root:Value(if known then known.rows else {}),
			plugins = h7.Root:Value(if known then known.plugins else {}),
			threads = h7.Root:Value({} :: { Group }),
			tab = h7.Root:Value("day"),
			selected = h7.Root:Value(nil :: string?),
			reading = h7.Root:Value(false),
			limits = h7.Root:Value({} :: { [string]: Asked }),
		}
		views[win.Id] = view
		-- Codex and Claude are started for it: only once its tab shows.
		local wanted = false
		view.tab.Changed:Connect(function(tab: string)
			if tab == "limits" and not wanted then
				wanted = true
				askLimits(view)
			end
		end)
		showThreads(view)
		-- At once: the read takes seconds where there are many chats. A
		-- command's Run cannot wait, so it is awaited in a task.
		screen:Open(win)
		Tasks:Spawn(function()
			read(win, view)
		end)
	end,
})
