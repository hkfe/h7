-- usage: how full each session's context is and what the work costs, in the status line, with
-- daily totals for this project and for every project, and a nudge to /handoff before the context
-- fills up.

local DAY_PREFIX = "usage/day/" -- global and project memory: one total per day
local KEEP_DAYS = 60
local MAX_SLOTS = 4             -- status bars, one per recently active session; the host allows 8 panels
local STATUS_CHARS = 32         -- the host's limit for an h7.status segment
local PANEL = "usage"

h7.setting("statusline", {
    type = "boolean",
    default = true,
    description = "Show the meter in the status line (off: only as the plugin's status segment)",
})
h7.setting("warn_at", {
    type = "number",
    default = 80,
    description = "Context percentage at which a toast suggests /handoff",
})
h7.setting("alert_at", {
    type = "number",
    default = 95,
    description = "Context percentage at which the toast becomes a warning",
})
h7.setting("daily_budget", {
    type = "number",
    default = 0,
    description = "Warn once a day when the day's spend passes this many dollars (0: never)",
})

type Totals = { input: number, output: number, cost: number?, turns: number }
type Session = {
    input: number,
    output: number,
    cost: number?,
    turns: number,
    context: number?,  -- tokens in the context window now
    window: number?,   -- the context window's size
    warned: number,    -- 0, 1 (warn_at) or 2 (alert_at): the toast already shown
}

local sessions: { [string]: Session } = {}
local bars: { [string]: { id: string, used: number } } = {}
local budget_warned_day: string? = nil
local pruned_day: string? = nil

----------------------------------------------------------------------------------------------
-- Formatting

local function tokens(n: number): string
    if n >= 999500 then
        return string.format("%.1fM", n / 1e6)
    elseif n >= 1000 then
        return string.format("%.1fk", n / 1e3)
    end
    return tostring(math.floor(n))
end

local function dollars(n: number): string
    if n < 100 then
        return string.format("$%.2f", n)
    end
    return string.format("$%d", math.floor(n + 0.5))
end

local function day(offset: number?): string
    return os.date("%Y-%m-%d", os.time() - (offset or 0) * 86400) :: string
end

local function percent(s: Session): number?
    if s.context and s.window and s.window > 0 then
        return math.clamp(math.floor(s.context * 100 / s.window + 0.5), 0, 999)
    end
    return nil
end

local function setting_number(key: string, default: number): number
    local v = tonumber(h7.settings.get(key))
    return if v then v else default
end

----------------------------------------------------------------------------------------------
-- Totals

local function add_to(totals: any, input: number, output: number, cost: number?, turn: boolean): Totals
    local t: Totals = if type(totals) == "table"
        then {
            input = tonumber(totals.input) or 0,
            output = tonumber(totals.output) or 0,
            cost = tonumber(totals.cost),
            turns = tonumber(totals.turns) or 0,
        }
        else { input = 0, output = 0, cost = nil, turns = 0 }
    t.input += input
    t.output += output
    if cost then
        t.cost = (t.cost or 0) + cost
    end
    if turn then
        t.turns += 1
    end
    return t
end

local function prune(today: string, session: string)
    if pruned_day == today then
        return
    end
    pruned_day = today
    local oldest = day(KEEP_DAYS)
    for _, scope in { "global", "project" } do
        local opts = if scope == "project" then { session = session } else nil
        for _, key in h7.memory.list(scope, DAY_PREFIX, opts) do
            if string.sub(key, #DAY_PREFIX + 1) < oldest then
                h7.memory.delete(scope, key, opts)
            end
        end
    end
end

local function record(session: string, input: number, output: number, cost: number?)
    local today = day()
    local key = DAY_PREFIX .. today
    h7.memory.update("global", key, function(old)
        return add_to(old, input, output, cost, true)
    end)
    h7.memory.update("project", key, function(old)
        return add_to(old, input, output, cost, true)
    end, { session = session })
    prune(today, session)
end

local function day_totals(scope: string, session: string?, days: number): Totals
    local sum: Totals = { input = 0, output = 0, cost = nil, turns = 0 }
    if scope == "project" and not session then
        return sum
    end
    local opts = if scope == "project" then { session = session } else nil
    for i = 0, days - 1 do
        local t = h7.memory.get(scope, DAY_PREFIX .. day(i), opts)
        if type(t) == "table" then
            sum = add_to(sum, tonumber(t.input) or 0, tonumber(t.output) or 0, tonumber(t.cost), false)
            sum.turns += tonumber(t.turns) or 0
        end
    end
    return sum
end

----------------------------------------------------------------------------------------------
-- The meter

local function session_of(id: string): Session
    local s = sessions[id]
    if not s then
        s = { input = 0, output = 0, cost = nil, turns = 0, context = nil, window = nil, warned = 0 }
        sessions[id] = s
    end
    return s
end

-- The meter's parts, most important first: { text, tone }.
local function parts(id: string): { { text: string, tone: string } }
    local s = sessions[id]
    if not s then
        return {}
    end
    local out = {}
    local pct = percent(s)
    if pct then
        local tone = if pct >= setting_number("alert_at", 95)
            then "error"
            elseif pct >= setting_number("warn_at", 80) then "warn"
            else "ok"
        table.insert(out, { text = "ctx " .. pct .. "%", tone = tone })
    end
    if s.input + s.output > 0 then
        table.insert(out, { text = tokens(s.input + s.output) .. " tok", tone = "dim" })
    end
    if s.cost then
        table.insert(out, { text = dollars(s.cost), tone = "dim" })
    end
    local today = h7.memory.get("global", DAY_PREFIX .. day())
    local spent = if type(today) == "table" then tonumber(today.cost) else nil
    if spent then
        local budget = setting_number("daily_budget", 0)
        table.insert(out, { text = dollars(spent) .. " today", tone = if budget > 0 and spent >= budget then "warn" else "dim" })
    end
    return out
end

local function status_text(id: string): string?
    local list = parts(id)
    while #list > 0 do
        local texts = {}
        for _, p in list do
            table.insert(texts, p.text)
        end
        local text = table.concat(texts, " · ")
        if utf8.len(text) and (utf8.len(text) :: number) <= STATUS_CHARS then
            return text
        end
        table.remove(list)
    end
    return nil
end

local function clear_bar(id: string)
    local bar = bars[id]
    if bar then
        pcall(h7.ui.clear, "statusline", bar.id)
        bars[id] = nil
    end
end

local function slot_for(id: string)
    local bar = bars[id]
    if bar then
        return bar
    end
    local used, oldest = {}, nil
    for other, b in bars do
        used[b.id] = true
        if oldest == nil or b.used < bars[oldest].used then
            oldest = other
        end
    end
    local slot = nil
    for i = 1, MAX_SLOTS do
        if not used["meter" .. i] then
            slot = "meter" .. i
            break
        end
    end
    if slot == nil and oldest then
        slot = bars[oldest].id
        bars[oldest] = nil
    end
    bar = { id = slot :: string, used = 0 }
    bars[id] = bar
    return bar
end

local function refresh(id: string)
    h7.status_changed()
    if not h7.settings.get("statusline") then
        clear_bar(id)
        return
    end
    local list = parts(id)
    if #list == 0 then
        clear_bar(id)
        return
    end
    local segments = {}
    for i, p in list do
        local sep = if i == 1 then " " else " · "
        table.insert(segments, { text = sep .. p.text .. (if i == #list then " " else ""), tone = p.tone, align = "right" })
    end
    local bar = slot_for(id)
    bar.used = h7.now()
    pcall(h7.ui.statusline, segments, { id = bar.id, session = id, priority = 2 })
end

local function warn_context(id: string, s: Session)
    local pct = percent(s)
    if not pct then
        return
    end
    local warn_at, alert_at = setting_number("warn_at", 80), setting_number("alert_at", 95)
    local level = if pct >= alert_at then 2 elseif pct >= warn_at then 1 else 0
    if level < s.warned then
        s.warned = level -- the context shrank (a compaction or a handoff): warn again next time
    elseif level > s.warned then
        s.warned = level
        local short = string.sub(id, 1, 8)
        if level == 2 then
            h7.ui.notify("usage: session " .. short .. " has used " .. pct .. "% of its context; /handoff now", { level = "warn", timeout_ms = 10000 })
        else
            h7.ui.notify("usage: session " .. short .. " is at " .. pct .. "% of its context; /handoff carries it to a fresh one", { level = "info", timeout_ms = 8000 })
        end
    end
end

local function warn_budget()
    local budget = setting_number("daily_budget", 0)
    if budget <= 0 then
        return
    end
    local today = day()
    if budget_warned_day == today then
        return
    end
    local t = h7.memory.get("global", DAY_PREFIX .. today)
    local spent = if type(t) == "table" then tonumber(t.cost) else nil
    if spent and spent >= budget then
        budget_warned_day = today
        h7.ui.notify("usage: " .. dollars(spent) .. " spent today, past the daily budget of " .. dollars(budget), { level = "warn", timeout_ms = 10000 })
    end
end

h7.on("usage", function(event, ctx)
    local input = math.max(0, tonumber(event.input_tokens) or 0)
    local output = math.max(0, tonumber(event.output_tokens) or 0)
    local cost = tonumber(event.cost_usd)
    local s = session_of(ctx.session)
    s.input += input
    s.output += output
    if cost then
        s.cost = (s.cost or 0) + cost
    end
    s.turns += 1
    -- The context after the turn, from both Claude and Codex (H7 with `context_usage`). A
    -- usage event without them keeps what the raw Codex event said (older H7).
    local context, window = tonumber(event.context_tokens), tonumber(event.context_window)
    if context then
        s.context = context
        s.window = window or s.window
    end
    record(ctx.session, input, output, cost)
    warn_context(ctx.session, s)
    warn_budget()
    refresh(ctx.session)
    return nil
end)

-- Codex reports its context in `thread/tokenUsage/updated`, which H7 passes on as a raw event.
-- An H7 with `context_usage` also puts it on the turn's usage event; this keeps older ones working.
h7.on("raw", function(event, ctx)
    local data = event.data
    if type(data) ~= "table" or data.method ~= "thread/tokenUsage/updated" or type(data.params) ~= "table" then
        return nil
    end
    local usage = data.params.tokenUsage
    if type(usage) ~= "table" then
        return nil
    end
    local window = tonumber(usage.modelContextWindow)
    local last = usage.last
    if not window or type(last) ~= "table" then
        return nil
    end
    local used = tonumber(last.totalTokens)
        or ((tonumber(last.inputTokens) or 0) + (tonumber(last.outputTokens) or 0))
    local s = session_of(ctx.session)
    s.context, s.window = used, window
    warn_context(ctx.session, s)
    refresh(ctx.session)
    return nil
end)

h7.on("session_exited", function(_, ctx)
    sessions[ctx.session] = nil
    clear_bar(ctx.session)
    return nil
end)

h7.status(function(ctx)
    return status_text(ctx.session)
end)

----------------------------------------------------------------------------------------------
-- /usage

local function cell_tokens(t: Totals): string
    return tokens(t.input) .. " in · " .. tokens(t.output) .. " out"
end

local function cell_cost(t: Totals): any
    if t.cost then
        return dollars(t.cost)
    end
    return { text = "–", style = "dim" }
end

local PERIODS = { { "Today", 1 }, { "7 days", 7 }, { "30 days", 30 } }

local function table_widget(session: string?)
    local rows = {}
    for _, p in PERIODS do
        local label, days = p[1], p[2]
        local here = day_totals("project", session, days)
        local all = day_totals("global", nil, days)
        table.insert(rows, {
            id = label,
            cells = { { text = label, style = "title" }, cell_tokens(here), cell_cost(here), cell_tokens(all), cell_cost(all) },
        })
    end
    if session and sessions[session] then
        local s = sessions[session]
        local pct = percent(s)
        table.insert(rows, {
            id = "session",
            cells = {
                { text = "This session", style = "title" },
                cell_tokens({ input = s.input, output = s.output, cost = s.cost, turns = s.turns }),
                cell_cost({ input = s.input, output = s.output, cost = s.cost, turns = s.turns }),
                if pct then "ctx " .. pct .. "%" else { text = "ctx –", style = "dim" },
                s.turns .. (if s.turns == 1 then " turn" else " turns"),
            },
        })
    end
    return {
        type = "table",
        columns = {
            { title = "", width = 13 },
            { title = "This project", width = 22 },
            { title = "Cost", width = 9 },
            { title = "All projects", width = 22 },
            { title = "Cost", width = 9 },
        },
        rows = rows,
    }
end

local panel_session: string? = nil

local function summary(session: string?): string
    local here = day_totals("project", session, 1)
    local all = day_totals("global", nil, 1)
    local function one(t: Totals): string
        local text = tokens(t.input + t.output) .. " tokens"
        if t.cost then
            text ..= ", " .. dollars(t.cost)
        end
        return text
    end
    return "today: " .. one(here) .. " in this project, " .. one(all) .. " in all"
end

h7.command({ name = "usage", description = "Tokens and spend: today, 7 and 30 days, this project and all" }, function(args, ctx)
    local session = if type(ctx.session) == "string" then ctx.session else nil
    local sub = string.match(args or "", "^%s*(%S*)") or ""
    if sub == "" then
        if panel_session ~= nil and panel_session == session then
            pcall(h7.ui.remove, PANEL)
            panel_session = nil
        else
            panel_session = session
            h7.ui.panel({
                id = PANEL,
                region = "bottom",
                title = "Usage",
                height = 6,
                session = session,
                widget = table_widget(session),
            })
        end
        ctx.notice(summary(session))
    elseif sub == "today" then
        ctx.notice(summary(session))
    elseif sub == "now" then
        local list = if session then parts(session) else {}
        local texts = {}
        for _, p in list do
            table.insert(texts, p.text)
        end
        ctx.notice(if #texts > 0 then table.concat(texts, " · ") else "no usage reported yet in this session")
    else
        error({ code = "invalid_argument", message = "usage: /usage [today | now]" })
    end
end)

-- Keep the open panel current as turns end.
h7.on("turn_completed", function(_, ctx)
    if panel_session == ctx.session then
        pcall(h7.ui.update, PANEL, table_widget(panel_session))
    end
    return nil
end)
