-- notify: lets you leave the terminal. A desktop notification when a turn that took a while
-- ends, when an approval waits unanswered, or when a session fails.
--
-- Nothing is shown while a window that has your focus shows the session (`h7.ui.focused`). On
-- an h7 without that, time stands in for it: a short turn or an approval answered within seconds
-- means you were there.

h7.setting("min_turn_secs", {
    type = "number",
    default = 20,
    description = "Notify when a turn that took at least this many seconds ends (0: never)",
})
h7.setting("on_approval", {
    type = "boolean",
    default = true,
    description = "Notify when an approval waits unanswered",
})
h7.setting("approval_wait_secs", {
    type = "number",
    default = 8,
    description = "How long an approval waits before the notification",
})
h7.setting("when_focused", {
    type = "boolean",
    default = false,
    description = "Notify even while a focused window shows the session",
})
h7.setting("on_error", {
    type = "boolean",
    default = true,
    description = "Notify when a turn fails or the backend reports an error",
})

local TITLE_MAX = 100
local BODY_MAX = 300

local started: { [string]: number } = {} -- session -> when its turn began (ms)
local pending: { [string]: { [string]: boolean } } = {} -- session -> open approval ids
local muted_until = 0
local last_failure: { [string]: number } = {} -- session -> when we last said it failed

local function number_setting(key: string, default: number): number
    local n = tonumber(h7.settings.get(key))
    if n == nil or n ~= n or n < 0 then
        return default
    end
    return n
end

local function short(session: string): string
    return string.sub(session, 1, 8)
end

local function first_line(text: any, max: number): string
    if type(text) ~= "string" then
        return ""
    end
    local line = string.match(text, "^%s*([^\n]*)") or ""
    line = string.gsub(line, "%s+", " ")
    if #line > max then
        -- Cut on a character boundary.
        local cut = max - 1
        while cut > 0 and string.find(string.sub(line, cut + 1, cut + 1), "[\128-\191]") do
            cut -= 1
        end
        line = string.sub(line, 1, cut) .. "…"
    end
    return line
end

local function duration(ms: number): string
    local s = math.floor(ms / 1000 + 0.5)
    if s < 60 then
        return tostring(s) .. "s"
    end
    local m = s // 60
    if m < 60 then
        return string.format("%dm %02ds", m, s % 60)
    end
    return string.format("%dh %02dm", m // 60, m % 60)
end

-- True if a window with the user's focus shows `session`, so they see it there already.
local function watched(session: string?): boolean
    if h7.settings.get("when_focused") == true or not h7.has("ui_focus") then
        return false
    end
    local ok, focused = pcall(h7.ui.focused, session)
    return ok and focused == true
end

-- Shows a notification, off the hook's path; logs why when the desktop says no. With a session,
-- nothing is shown while a focused window shows it.
local function send(title: string, body: string, session: string?)
    if h7.now() < muted_until then
        return
    end
    if session ~= nil and watched(session) then
        return
    end
    if h7.os == nil or h7.os.notify == nil then
        return
    end
    h7.after(0, function()
        local ok, result = pcall(h7.os.notify, { title = first_line(title, TITLE_MAX), body = body })
        if not ok then
            h7.log.warn("notify failed: " .. tostring(if type(result) == "table" then result.message else result))
        elseif not result.ok then
            h7.log.info("no notification: " .. tostring(result.reason))
        end
    end)
end

h7.on("user_message", function(_event, ctx)
    started[ctx.session] = h7.now()
    return nil
end)

h7.on("turn_completed", function(event, ctx)
    local session = ctx.session
    local began = started[session]
    started[session] = nil
    if event.is_error then
        if h7.settings.get("on_error") ~= false then
            last_failure[session] = h7.now()
            send("h7: turn failed · " .. short(session), first_line(event.result, BODY_MAX), session)
        end
        return nil
    end
    local min_secs = number_setting("min_turn_secs", 20)
    if began == nil or min_secs == 0 then
        return nil
    end
    local took = h7.now() - began
    if took < min_secs * 1000 then
        return nil
    end
    local body = first_line(event.result, BODY_MAX)
    send(
        "h7: done in " .. duration(took) .. " · " .. short(session),
        if body ~= "" then body else "The turn ended.",
        session
    )
    return nil
end)

local function describe(event: any): string
    local input = if type(event.input) == "table" then event.input else {}
    local detail = input.command or input.file_path or input.path or input.url or input.pattern
    local tool = tostring(event.tool or event.kind or "a tool")
    tool = string.gsub(tool, "^mcp__h7__", "h7.")
    if type(detail) == "string" then
        return tool .. ": " .. first_line(detail, BODY_MAX - #tool - 2)
    end
    return tool
end

h7.on("approval_requested", function(event, ctx)
    if h7.settings.get("on_approval") == false then
        return nil
    end
    local session, id = ctx.session, tostring(event.id)
    pending[session] = pending[session] or {}
    pending[session][id] = true
    local text = describe(event)
    h7.after(number_setting("approval_wait_secs", 8) * 1000, function()
        local open = pending[session]
        if open and open[id] then
            send("h7: approval waiting · " .. short(session), text, session)
        end
    end)
    return nil
end)

h7.on("approval_resolved", function(event, ctx)
    local open = pending[ctx.session]
    if open then
        open[tostring(event.id)] = nil
    end
    return nil
end)

h7.on("backend_error", function(event, ctx)
    if h7.settings.get("on_error") == false then
        return nil
    end
    -- A failed turn usually follows; say it once.
    local last = last_failure[ctx.session]
    if last and h7.now() - last < 5000 then
        return nil
    end
    last_failure[ctx.session] = h7.now()
    send("h7: backend error · " .. short(ctx.session), first_line(event.message, BODY_MAX), ctx.session)
    return nil
end)

h7.on("session_exited", function(_event, ctx)
    started[ctx.session] = nil
    pending[ctx.session] = nil
    last_failure[ctx.session] = nil
    return nil
end)

local USAGE = "usage: /notify [test | mute [minutes] | unmute]"

h7.command("notify", {
    description = "Test or mute desktop notifications",
    args = {
        {
            name = "args",
            type = "rest",
            optional = true,
            description = "test, mute [minutes] or unmute",
            complete = function(prefix)
                local out = {}
                for _, word in { "test", "mute", "unmute" } do
                    if string.sub(word, 1, #prefix) == prefix then
                        table.insert(out, word)
                    end
                end
                return out
            end,
        },
    },
}, function(args, ctx)
    local line = if type(args) == "table" and type(args.args) == "string" then args.args else ""
    local word, rest = string.match(line, "^%s*(%S*)%s*(.-)%s*$")
    if word == "" then
        local state = if h7.now() < muted_until
            then "muted for " .. duration(muted_until - h7.now())
            else "on"
        if h7.has("ui_focus") and h7.settings.get("when_focused") ~= true then
            state ..= ", quiet while a focused window shows the session"
        end
        ctx.notice(
            "notify: "
                .. state
                .. "; turns of "
                .. tostring(number_setting("min_turn_secs", 20))
                .. "s or more, approvals after "
                .. tostring(number_setting("approval_wait_secs", 8))
                .. "s. "
                .. USAGE
        )
    elseif word == "test" then
        if h7.os == nil or h7.os.notify == nil then
            ctx.notice("notify: this h7 has no notification bridge (h7.os); update h7", "error")
            return
        end
        local ok, result = pcall(h7.os.notify, { title = "h7", body = "Notifications work." })
        if not ok then
            ctx.notice("notify: " .. tostring(if type(result) == "table" then result.message else result), "error")
        elseif result.ok then
            ctx.notice("notify: sent a test notification")
        else
            local why = ({
                unsupported = "this desktop has no notification tool h7 can use",
                no_window = "no window or desktop can show it (over SSH or headless?)",
                rate_limited = "too many notifications just now",
                timeout = "the window did not answer in time",
                failed = "the desktop refused it",
            })[result.reason] or tostring(result.reason)
            ctx.notice("notify: no notification: " .. why, "warn")
        end
    elseif word == "mute" then
        local minutes = tonumber(rest ~= "" and rest or "60")
        if minutes == nil or minutes <= 0 or minutes > 24 * 60 then
            ctx.notice("notify: mute takes minutes, 1 to 1440", "warn")
            return
        end
        muted_until = h7.now() + minutes * 60000
        ctx.notice("notify: muted for " .. duration(minutes * 60000))
    elseif word == "unmute" then
        muted_until = 0
        ctx.notice("notify: on")
    else
        ctx.notice("notify: " .. USAGE, "warn")
    end
end)
