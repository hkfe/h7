--!strict
-- usage: tokens and costs for the last 30 days (or /usage <days>), in the
-- Usage panel (spec 9.6: clients list it with the other plugin panels):
--
--   Stored chats   History:Usage, from the agent CLIs' own files: by UTC
--                  day, newest first, and by model, most tokens first,
--                  with costs from the list prices in prices.luau
--   H7 threads     Usage:Days, what each agent reported for H7's own
--                  turns, by model
--
-- Its buttons read 7, 30 or 90 days, or the same days again. Nothing is
-- read until /usage or a button asks: reading the agents' files takes a
-- while, and the panel is there from the start.

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local History = h7:GetService("History")
local Usage = h7:GetService("Usage")
local Report = require("./report")

local PANEL = "usage"
local DAY_MS = 86400000
local DEFAULT_DAYS = 30
local MAX_DAYS = 3650
-- A panel table holds at most 256 rows.
local MAX_ROWS = 256

-- What the panel shows.
type View = {
	days: number,
	-- Reading now: the panel says so above what it showed last.
	reading: boolean,
	stored: { HistoryUsageRow }?,
	storedError: string?,
	reported: { UsageDayUsage }?,
	reportedError: string?,
	-- A word about the last /usage argument that was not a number of days.
	note: string?,
}

local view: View = { days = DEFAULT_DAYS, reading = false }
-- Each read has a serial: an older read's answers never replace a newer one's.
local serial = 0

local function plural(n: number, one: string): string
	return string.format("%d %s%s", n, one, if n == 1 then "" else "s")
end

-- Days the panel lists one by one; the rest are summed in the totals.
local DAY_ROWS = 14

local function button(id: string, label: string, args: string): any
	return { Id = id, Kind = "button", Label = label, Command = "usage", Args = args }
end

local function utcDay(ms: number): string
	return os.date("!%Y-%m-%d", ms // 1000) :: string
end

local function draw()
	local elements: { any } = {}
	local function add(e: any)
		table.insert(elements, e)
	end
	local title = string.format("Usage, last %s", plural(view.days, "day"))
	if view.note then
		add({ Id = "note", Kind = "text", Text = view.note, Tone = "warn" })
	end
	if view.reading then
		add({ Id = "reading", Kind = "text", Text = "Reading your chats…", Tone = "dim" })
	elseif view.stored == nil and view.storedError == nil then
		-- Reading the agents' files takes a while, so it waits to be asked.
		add({ Id = "unread", Kind = "text", Text = "Nothing read yet. Pick a period below, or run /usage 7." })
	end

	-- At a glance: today, this week, the period, from the stored chats.
	if view.storedError then
		add({ Id = "stored-error", Kind = "text", Text = view.storedError, Tone = "error" })
	elseif view.stored then
		local stored = view.stored
		local now = Tasks:Now()
		local today = utcDay(now)
		local yesterday = utcDay(now - DAY_MS)
		local byDay = Report.rollup(stored, "day")
		local byModel = Report.rollup(stored, "model")
		local total, totalCost = Report.sum(byDay)
		if #byDay == 0 then
			add({ Id = "stored-total", Kind = "text", Text = "No use in these days." })
		else
			local summary: { { string } } = {}
			local dayTokens, dayCost = Report.since(stored, today)
			table.insert(summary, { "Today", Report.short(dayTokens), Report.price(dayCost) })
			if view.days > 7 then
				local weekTokens, weekCost = Report.since(stored, utcDay(now - 6 * DAY_MS))
				table.insert(summary, { "Last 7 days", Report.short(weekTokens), Report.price(weekCost) })
			end
			table.insert(summary, { "Last " .. plural(view.days, "day"), Report.short(total), Report.price(totalCost) })
			add({ Id = "summary", Kind = "table", Columns = { "Period", "Tokens", "Cost" }, Rows = summary })
			local note = "From your stored chats. Costs are estimates at API list prices: on a subscription "
				.. "such as Claude Pro or Max you pay the plan instead, and the status line shows its limits "
				.. "once they get close."
			if totalCost.partial then
				note ..= " \"+\" means some models have no price."
			end
			add({ Id = "stored-head", Kind = "text", Text = note, Tone = "dim" })

			local models: { { string } } = {}
			for i, g in byModel do
				if i > MAX_ROWS then
					break
				end
				table.insert(models, { g.name, Report.short(g.tokens), Report.share(g.tokens, total), Report.price(g) })
			end
			add({ Id = "by-model", Kind = "table", Columns = { "Model", "Tokens", "Share", "Cost" }, Rows = models })

			local days: { { string } } = {}
			for i, g in byDay do
				if i > DAY_ROWS then
					break
				end
				table.insert(days, { Report.dayLabel(g.name, today, yesterday), Report.short(g.tokens), Report.price(g) })
			end
			add({ Id = "by-day", Kind = "table", Columns = { "Day (UTC)", "Tokens", "Cost" }, Rows = days })
			local more = #byDay - DAY_ROWS
			add({
				Id = "stored-total",
				Kind = "text",
				Text = if more > 0
					then string.format(
						"%s with use; %s before these are in the totals above.",
						plural(#byDay, "day"),
						plural(more, "more day")
					)
					else string.format("%s with use.", plural(#byDay, "day")),
				Tone = "dim",
			})
		end
	end

	-- What H7's own threads ran, as the agents reported it.
	if view.reportedError then
		add({ Id = "reported-error", Kind = "text", Text = view.reportedError, Tone = "error" })
	elseif view.reported then
		local byModel = Report.reported(view.reported)
		if #byModel > 0 then
			local rows: { { string } } = {}
			for i, g in byModel do
				if i > MAX_ROWS then
					break
				end
				table.insert(rows, { g.name, tostring(g.count), Report.short(g.tokens), Report.money(g) })
			end
			add({
				Id = "reported",
				Kind = "table",
				Columns = { "In H7's threads", "Turns", "Tokens", "Cost" },
				Rows = rows,
			})
			add({
				Id = "reported-head",
				Kind = "text",
				Text = "Turns run in H7's threads, with the cost each agent reported for them.",
				Tone = "dim",
			})
		end
	end

	add(button("days-7", "7 days", "7"))
	add(button("days-30", "30 days", "30"))
	add(button("days-90", "90 days", "90"))
	add(button("again", "Refresh", tostring(view.days)))
	UI:SetPanel(PANEL, { Title = title, Elements = elements })
end

-- What failed and why, then what to do about it when the error says.
local function failure(what: string, err: H7Error?): string
	if not err then
		return what
	end
	local text = string.format("%s: %s", what, err.message)
	if err.next and err.next ~= "" then
		text ..= "\n" .. err.next
	end
	return text
end

--- Reads both sources for view.days, then draws. A read started later wins.
local function read()
	serial += 1
	local mine = serial
	view.reading = true
	draw()
	Tasks:Spawn(function()
		local now = Tasks:Now()
		local sinceMs = math.max(0, now - view.days * DAY_MS)
		local sinceDay = os.date("!%Y-%m-%d", sinceMs // 1000) :: string
		local stored, storedErr = History:Usage(nil, sinceMs):Await()
		local reported, reportedErr = Usage:Days(sinceDay):Await()
		if mine ~= serial then
			return
		end
		view.reading = false
		view.stored = stored
		view.storedError = if stored == nil then failure("Your stored chats could not be read", storedErr) else nil
		view.reported = reported
		view.reportedError = if reported == nil then failure("H7's turns could not be read", reportedErr) else nil
		draw()
	end)
end

-- /usage [days]: the days to show, 30 by default, in the panel it opens
-- in the window that ran it.
Input:Command("usage", function(inv)
	local args = string.match(inv.Args or "", "^%s*(.-)%s*$") or ""
	view.note = nil
	if args == "" then
		view.days = DEFAULT_DAYS
	else
		local n = tonumber(args)
		if n and n >= 1 and n == math.floor(n) then
			view.days = math.min(n, MAX_DAYS)
		else
			view.note = string.format("/usage takes a number of days, such as /usage 7; %q is not one", args)
		end
	end
	read()
	inv:Open("panel." .. PANEL)
end)

draw()
