-- usage: what the agents cost, per session and per day, across every session on this machine.
--
-- Each session's running totals come from the server (the status ctx). Daily totals are kept
-- by this plugin from the `usage` events, in global memory under `usage/day/YYYY-MM-DD` (UTC).

local DAY_MS = 86400000
local MAX_SLOTS = 4 -- statusline bars (ids status1..4), one per session, least recently used reused
local FLUSH_MS = 2000

h7.setting("status", {
    type = "boolean",
    default = true,
    description = "Show the session's tokens and cost in the status line",
})
h7.setting("daily_budget", {
    type = "number",
    default = 0,
    description = "Warn once a day when the day's cost passes this many US dollars (0: never)",
})
h7.setting("keep_days", {
    type = "number",
    default = 90,
    description = "Days of daily totals to keep",
})

----------------------------------------------------------------------------------------------
-- Dates and numbers

-- `YYYY-MM-DD` (UTC) of a day number since 1970-01-01 (Howard Hinnant's civil_from_days).
local function date_of(day: number): string
    local z = day + 719468
    local era = (if z >= 0 then z else z - 146096) // 146097
    local doe = z - era * 146097
    local yoe = (doe - doe // 1460 + doe // 36524 - doe // 146096) // 365
    local y = yoe + era * 400
    local doy = doe - (365 * yoe + yoe // 4 - yoe // 100)
    local mp = (5 * doy + 2) // 153
    local d = doy - (153 * mp + 2) // 5 + 1
    local m = if mp < 10 then mp + 3 else mp - 9
    if m <= 2 then
        y += 1
    end
    return string.format("%04d-%02d-%02d", y, m, d)
end

local function today(): number
    return h7.now() // DAY_MS
end

local function tokens(n: number): string
    if n >= 1e6 then
        return string.format("%.1fM", n / 1e6)
    elseif n >= 1e4 then
        return string.format("%.0fk", n / 1e3)
    elseif n >= 1e3 then
        return string.format("%.1fk", n / 1e3)
    end
    return tostring(math.floor(n))
end

local function dollars(c: number?): string
    if c == nil then
        return "–"
    elseif c < 100 then
        return string.format("$%.2f", c)
    end
    return string.format("$%.0f", c)
end

----------------------------------------------------------------------------------------------
-- Per session (what the server counts) and the pending daily deltas

type Totals = { input: number, output: number, cost: number?, turns: number }

local sessions: { [string]: { input: number, output: number, cost: number?, model: string? } } = {}
local pending: { [string]: Totals } = {} -- day key -> what was used since the last flush
local by_model: { [string]: { [string]: Totals } } = {} -- day key -> model -> pending
local flushing = false
local warned_day = nil

local function add(into: Totals, input: number, output: number, cost: number?)
    into.input += input
    into.output += output
    into.turns += 1
    if cost then
        into.cost = (into.cost or 0) + cost
    end
end

local function empty(): Totals
    return { input = 0, output = 0, cost = nil, turns = 0 }
end

local function key_of(day: number): string
    return "usage/day/" .. date_of(day)
end

local function stored(day: number): Totals
    local value = h7.memory.get("global", key_of(day))
    if type(value) ~= "table" then
        return empty()
    end
    return {
        input = tonumber(value.input) or 0,
        output = tonumber(value.output) or 0,
        cost = tonumber(value.cost),
        turns = tonumber(value.turns) or 0,
        models = value.models,
    } :: any
end

local function prune()
    local keep = tonumber(h7.settings.get("keep_days")) or 90
    keep = math.clamp(math.floor(keep), 1, 3650)
    local oldest = key_of(today() - keep + 1)
    for _, key in h7.memory.list("global", "usage/day/") do
        if key < oldest then
            h7.memory.delete("global", key)
        end
    end
end

local function check_budget(day: number)
    local budget = tonumber(h7.settings.get("daily_budget")) or 0
    if budget <= 0 or warned_day == day then
        return
    end
    local t = stored(day)
    if t.cost and t.cost >= budget then
        warned_day = day
        h7.ui.notify(string.format("usage: today's cost is %s, past the daily budget of %s", dollars(t.cost), dollars(budget)), { level = "warn" })
    end
end

local function flush()
    flushing = false
    local days, models = pending, by_model
    pending, by_model = {}, {}
    local any = false
    for key, delta in days do
        h7.memory.update("global", key, function(old)
            local t = if type(old) == "table" then old else {}
            t.input = (tonumber(t.input) or 0) + delta.input
            t.output = (tonumber(t.output) or 0) + delta.output
            t.turns = (tonumber(t.turns) or 0) + delta.turns
            if delta.cost then
                t.cost = (tonumber(t.cost) or 0) + delta.cost
            end
            t.models = if type(t.models) == "table" then t.models else {}
            for model, m in models[key] or {} do
                local into = t.models[model] or {}
                into.input = (tonumber(into.input) or 0) + m.input
                into.output = (tonumber(into.output) or 0) + m.output
                into.turns = (tonumber(into.turns) or 0) + m.turns
                if m.cost then
                    into.cost = (tonumber(into.cost) or 0) + m.cost
                end
                t.models[model] = into
            end
            return t
        end)
        any = true
    end
    if any then
        check_budget(today())
    end
end

local function schedule_flush()
    if not flushing then
        flushing = true
        h7.after(FLUSH_MS, function()
            local ok, err = pcall(flush)
            if not ok then
                flushing = false
                error(err)
            end
        end)
    end
end

----------------------------------------------------------------------------------------------
-- The status line

local bars: { [string]: { id: string, used: number } } = {}

local function segments_of(session: string)
    local s = sessions[session]
    if not s or (s.input == 0 and s.output == 0) then
        return nil
    end
    local out = { { text = "↑" .. tokens(s.input) .. " ↓" .. tokens(s.output), tone = "dim" } }
    if s.cost then
        table.insert(out, { text = dollars(s.cost), tone = "dim" })
    end
    return out
end

local function refresh_bar(session: string)
    local segs = if h7.settings.get("status") then segments_of(session) else nil
    local bar = bars[session]
    if not segs then
        if bar then
            pcall(h7.ui.clear, "statusline", bar.id)
            bars[session] = nil
        end
        return
    end
    if not bar then
        local used, oldest = {}, nil
        for other, b in bars do
            used[b.id] = true
            if oldest == nil or b.used < bars[oldest].used then
                oldest = other
            end
        end
        local id = nil
        for i = 1, MAX_SLOTS do
            if not used["status" .. i] then
                id = "status" .. i
                break
            end
        end
        if id == nil and oldest then
            id = bars[oldest].id
            bars[oldest] = nil
        end
        bar = { id = id :: string, used = 0 }
        bars[session] = bar
    end
    bar.used = h7.now()
    local row = {}
    for i, seg in segs do
        row[i] = { text = " " .. seg.text .. (if i == #segs then " " else ""), tone = seg.tone }
    end
    -- Low priority: on a narrow window the branch and the tests go first.
    pcall(h7.ui.statusline, row, { id = bar.id, session = session, priority = 1 })
end

----------------------------------------------------------------------------------------------
-- Hooks

h7.on("usage", function(event, ctx)
    local input = tonumber(event.input_tokens) or 0
    local output = tonumber(event.output_tokens) or 0
    local cost = tonumber(event.cost_usd)
    local s = sessions[ctx.session]
    if not s then
        s = { input = 0, output = 0, cost = nil, model = nil }
        sessions[ctx.session] = s
    end
    s.input += input
    s.output += output
    if cost then
        s.cost = (s.cost or 0) + cost
    end
    local key = key_of(today())
    local day = pending[key] or empty()
    pending[key] = day
    add(day, input, output, cost)
    local model = s.model or "unknown"
    by_model[key] = by_model[key] or {}
    local m = by_model[key][model] or empty()
    by_model[key][model] = m
    add(m, input, output, cost)
    schedule_flush()
    refresh_bar(ctx.session)
    h7.status_changed()
end)

h7.on("session_exited", function(_, ctx)
    local bar = bars[ctx.session]
    if bar then
        pcall(h7.ui.clear, "statusline", bar.id)
        bars[ctx.session] = nil
    end
    sessions[ctx.session] = nil
end)

-- The server's own totals: right after a reload too, and for turns from before the plugin.
h7.status(function(ctx)
    local s = sessions[ctx.session]
    local input, output = tonumber(ctx.input_tokens) or 0, tonumber(ctx.output_tokens) or 0
    local cost = tonumber(ctx.cost_usd)
    if not s or s.input ~= input or s.output ~= output or s.model ~= ctx.model then
        sessions[ctx.session] = { input = input, output = output, cost = cost, model = ctx.model }
        local session = ctx.session
        h7.after(1, function()
            refresh_bar(session)
        end)
    end
    local segs = segments_of(ctx.session)
    if not segs then
        return nil
    end
    local parts = {}
    for i, seg in segs do
        parts[i] = seg.text
    end
    return table.concat(parts, " ")
end)

----------------------------------------------------------------------------------------------
-- /usage

local function sum(from_day: number, to_day: number): Totals
    local t = empty()
    for day = from_day, to_day do
        local d = stored(day)
        t.input += d.input
        t.output += d.output
        t.turns += d.turns
        if d.cost then
            t.cost = (t.cost or 0) + d.cost
        end
    end
    return t
end

-- The rows of /usage and of the usage_report tool: { id, label, t }.
local function describe(session: string?)
    pcall(flush) -- what is pending counts too
    local now = today()
    local rows = {}
    local function row(id: string, label: string, t)
        table.insert(rows, { id = id, label = label, t = t })
    end
    if session and sessions[session] then
        local s = sessions[session]
        row("session", "This session", { input = s.input, output = s.output, cost = s.cost, turns = nil })
    end
    row("today", "Today", sum(now, now))
    row("yesterday", "Yesterday", sum(now - 1, now - 1))
    row("week", "Last 7 days", sum(now - 6, now))
    row("month", "Last 30 days", sum(now - 29, now))
    local models = {}
    local day = stored(now) :: any
    if type(day.models) == "table" then
        for model, m in day.models do
            table.insert(models, {
                model = model,
                t = { input = tonumber(m.input) or 0, output = tonumber(m.output) or 0, cost = tonumber(m.cost), turns = tonumber(m.turns) or 0 },
            })
        end
        table.sort(models, function(a, b)
            return (a.t.cost or 0) > (b.t.cost or 0) or ((a.t.cost or 0) == (b.t.cost or 0) and a.model < b.model)
        end)
    end
    for _, m in models do
        row("model:" .. m.model, "  today, " .. m.model, m.t)
    end
    return rows
end

local function plain(rows): string
    local lines = {}
    for _, r in rows do
        local t = r.t
        table.insert(lines, string.format("%-22s %8s in  %8s out  %8s%s", r.label, tokens(t.input), tokens(t.output), dollars(t.cost),
            if t.turns then string.format("  %d turns", t.turns) else ""))
    end
    return table.concat(lines, "\n")
end

h7.command("usage", {
    description = "Tokens and cost: this session, today, the last 7 and 30 days",
}, function(_, ctx)
    local rows = describe(ctx.session)
    local table_rows = {}
    for _, r in rows do
        local t = r.t
        table.insert(table_rows, {
            id = r.id,
            cells = {
                { text = r.label, style = if string.sub(r.id, 1, 6) == "model:" then "dim" else "text" },
                tokens(t.input),
                tokens(t.output),
                { text = dollars(t.cost), style = "accent" },
                if t.turns then tostring(t.turns) else "",
            },
        })
    end
    local shown = pcall(ctx.overlay, {
        id = "usage",
        title = "Usage · days in UTC · costs as the backends report them",
        widget = {
            type = "table",
            columns = {
                { title = "", width = 28 },
                { title = "Input", width = 9 },
                { title = "Output", width = 9 },
                { title = "Cost", width = 9 },
                { title = "Turns" },
            },
            rows = table_rows,
        },
    })
    if not shown then
        ctx.notice(plain(rows))
    end
end)

h7.tool({
    name = "usage_report",
    description = "Tokens and cost of this session, today, the last 7 and the last 30 days",
    input_schema = { type = "object", properties = {} },
}, function(_, ctx)
    local out = { date = date_of(today()) }
    for _, r in describe(ctx.session) do
        out[r.id] = { input_tokens = r.t.input, output_tokens = r.t.output, cost_usd = r.t.cost, turns = r.t.turns }
    end
    return out
end)

h7.after(1, function()
    pcall(prune)
end)
