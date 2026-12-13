-- handoff: long sessions get slow and lose focus. /handoff asks the agent for a summary in a fixed
-- shape, starts a fresh session in the same folder and gives it the summary with its first
-- message, then switches the window to it.

local PENDING_KEY = "handoff/pending" -- session memory of the new session: the context it waits for
local SUMMARY_BYTES = 14 * 1024       -- the host attaches at most 16 KiB at once
local QUICK_MESSAGES = 6

h7.setting("timeout", {
    type = "number",
    default = 300,
    description = "Seconds to wait for the agent's summary (10 to 1800)",
})
h7.setting("close_old", {
    type = "boolean",
    default = false,
    description = "Close the old session once the new one has started",
})

local PROMPT = [[This session is being handed off: a fresh agent session will continue the work, and it will not see this conversation. Write the handoff summary now, in Markdown, with exactly these sections:

## Goal
## Decisions
(what was decided, and why)
## State of the code
(what works, what doesn't, what is half done)
## Files touched
## Open problems
## Next step

Be specific: names, paths, commands, error messages. Don't call tools (not even h7_reply) and don't change anything; only write the summary. Your final answer is your reply to this message.]]

local busy: { [string]: boolean } = {} -- sessions being handed off
-- The last handoff from each session: { to, at, quick, delivered = bytes once the new session took it }.
local last: { [string]: { to: string, quick: boolean, delivered: number? } } = {}
local origin: { [string]: string } = {} -- new session -> the session it continues

----------------------------------------------------------------------------------------------
-- Helpers

local function trim(s: string): string
    return (string.gsub(string.gsub(s, "^%s+", ""), "%s+$", ""))
end

local function short(id: string): string
    return string.sub(id, 1, 8)
end

-- Cuts `text` to at most `bytes`, on a UTF-8 boundary, marking the cut.
local function cut(text: string, bytes: number): string
    if #text <= bytes then
        return text
    end
    local n = bytes - 32
    while n > 0 do
        local b = string.byte(text, n + 1)
        if b == nil or b < 0x80 or b >= 0xC0 then
            break
        end
        n -= 1
    end
    return string.sub(text, 1, n) .. "\n\n[… cut by the handoff plugin]"
end

-- `/handoff [--to <backend>] [--quick] [--close] [note]`
local function parse(args: string)
    local out = { to = nil :: string?, quick = false, close = nil :: boolean?, note = "" }
    local rest = trim(args or "")
    while true do
        local flag, after = string.match(rest, "^(%-%-%a+)%s*(.*)$")
        if not flag then
            break
        end
        if flag == "--to" then
            local backend, tail = string.match(after, "^(%S+)%s*(.*)$")
            if not backend then
                error({ code = "invalid_argument", message = "usage: /handoff --to <backend> [note]" })
            end
            out.to, rest = backend, tail
        elseif flag == "--quick" then
            out.quick, rest = true, after
        elseif flag == "--close" then
            out.close, rest = true, after
        elseif flag == "--keep" then
            out.close, rest = false, after
        else
            error({ code = "invalid_argument", message = "unknown option " .. flag .. "; usage: /handoff [--to <backend>] [--quick] [--close|--keep] [note]" })
        end
    end
    out.note = rest
    return out
end

local function say(ctx, text: string, level: string?)
    if not pcall(ctx.notice, text, level) then
        pcall(h7.ui.notify, "handoff: " .. text, { level = level or "info" })
    end
end

----------------------------------------------------------------------------------------------
-- The summary

-- A reply that comes after its ask stopped waiting (a timeout) lands in this plugin's inbox.
-- Reading it keeps the inbox from filling up.
if h7.has("tunnel") then
    h7.tunnel.on(function(_msg) end)
end

-- The summary is an AgentTunnel ask: the agent's h7_reply, or H7's auto-reply with the final text
-- of its turn, so it can't get lost.
local function ask_summary(session: string, note: string): string
    if not h7.has("tunnel") then
        error({ code = "failed", message = "this h7 has no AgentTunnel (h7.tunnel)" })
    end
    local prompt = PROMPT
    if note ~= "" then
        prompt ..= "\n\nThe user's note for the next session (shape the summary around it): " .. note
    end
    local timeout = math.clamp(math.floor((tonumber(h7.settings.get("timeout")) or 300) * 1000), 10000, 1800000)
    local reply = h7.tunnel.ask("session:" .. session, prompt, { subject = "handoff summary", timeout = timeout })
    if type(reply.data) == "table" and reply.data.error then
        error({ code = "failed", message = "the agent's turn failed: " .. reply.body })
    end
    local text = reply.body
    if type(reply.data) == "table" and type(reply.data.summary) == "string" then
        text = reply.data.summary
    end
    if trim(text) == "" then
        error({ code = "failed", message = "the agent gave no summary" })
    end
    return trim(text)
end

local function file_of(input: any): string?
    if type(input) ~= "table" then
        return nil
    end
    for _, key in { "file_path", "path", "notebook_path", "file" } do
        if type(input[key]) == "string" then
            return input[key]
        end
    end
    return nil
end

-- A summary built from the transcript without asking the agent: the user's last messages, the
-- agent's last answer and the files its tools touched. For a session that cannot be asked.
local function quick_summary(session: string): string
    local info = h7.sessions.get(session)
    local from = math.max(0, info.last_seq - 3000)
    local users, files, seen = {}, {}, {}
    local last_answer = nil
    for _, item in h7.sessions.history(session, from, 3000) do
        local e = item.event
        if e.type == "user_message" and type(e.text) == "string" then
            table.insert(users, e.text)
            if #users > QUICK_MESSAGES then
                table.remove(users, 1)
            end
        elseif e.type == "assistant_text" and not e.partial and type(e.text) == "string" then
            last_answer = e.text
        elseif e.type == "tool_call" and (e.kind == "edit" or e.kind == "read") then
            local f = file_of(e.input)
            if f and not seen[f] then
                seen[f] = true
                table.insert(files, (if e.kind == "edit" then "edited " else "read ") .. f)
            end
        end
    end
    local lines = { "## The user's last messages" }
    for _, text in users do
        table.insert(lines, "- " .. cut((string.gsub(text, "\n", " ")), 600))
    end
    if last_answer then
        table.insert(lines, "")
        table.insert(lines, "## The agent's last answer")
        table.insert(lines, cut(last_answer, 4000))
    end
    if #files > 0 then
        table.insert(lines, "")
        table.insert(lines, "## Files the tools touched")
        for i = math.max(1, #files - 40), #files do
            table.insert(lines, "- " .. files[i])
        end
    end
    return table.concat(lines, "\n")
end

----------------------------------------------------------------------------------------------
-- The new session

local function start_session(old, backend: string, labels)
    -- Same permission mode when the backend is the same and plugins may use it; otherwise the
    -- backend's default. A mode that does not ask is refused by the host unless granted.
    local modes = {}
    if backend == old.backend and old.mode then
        table.insert(modes, old.mode)
    end
    table.insert(modes, h7.null)
    local last_error = nil
    for _, mode in modes do
        local opts = { backend = backend, cwd = old.cwd, labels = labels }
        if mode ~= h7.null then
            opts.permission_mode = mode
        end
        if backend == old.backend and old.model then
            opts.model = old.model -- GAP-2: honoured once sessions.create takes a model
        end
        local ok, id = pcall(h7.sessions.create, opts)
        if ok then
            return id, (if mode == h7.null then nil else mode)
        end
        last_error = id
    end
    error(last_error)
end

local function context_text(old_id: string, old_backend: string, summary: string, note: string, quick: boolean): string
    local how = if quick then "a digest of the previous session's transcript (the agent was not asked)" else "the previous agent's handoff summary"
    local text = "[handoff plugin] This session continues session " .. short(old_id) .. " (" .. old_backend .. "). "
        .. "Below is " .. how .. ". Read it before you act; check the files rather than trusting it blindly.\n\n"
        .. cut(summary, SUMMARY_BYTES)
    if note ~= "" then
        text ..= "\n\nThe user's note: " .. note
    end
    return text
end

local function handoff(ctx, opts)
    local old_id = ctx.session :: string
    local old = h7.sessions.get(old_id)
    local backend = opts.to or old.backend
    local quick = opts.quick
    local summary
    if not quick then
        say(ctx, "asking the agent for a handoff summary…")
        local ok, result = pcall(ask_summary, old_id, opts.note)
        if ok then
            summary = result
        else
            local message = if type(result) == "table" then tostring(result.message) else tostring(result)
            say(ctx, "the agent could not be asked (" .. message .. "); handing off a digest of the transcript instead", "warn")
            quick = true
        end
    end
    if quick then
        summary = quick_summary(old_id)
    end
    local labels = { role = "handoff", ["handoff-from"] = short(old_id) }
    local new_id, mode = start_session(old, backend, labels)
    -- The summary waits for the new session's first message (the note, or the user's).
    h7.memory.set("session", PENDING_KEY, context_text(old_id, old.backend, summary :: string, opts.note, quick), { session = new_id })
    last[old_id] = { to = new_id, quick = quick, delivered = nil }
    origin[new_id] = old_id
    pcall(h7.sessions.label, old_id, { ["handoff-to"] = short(new_id) })
    local moved = pcall(ctx.switch_session, new_id)
    local where = if mode then " in " .. mode else ""
    local text = "handed off to session " .. short(new_id) .. " (" .. backend .. where .. ")"
    if backend == old.backend and old.model then
        text ..= "; it starts on the backend's default model, not " .. old.model .. " (switch with /model)"
    end
    if not moved then
        text ..= "; switch to it in the session switcher"
    end
    say(ctx, text)
    if opts.note ~= "" then
        h7.sessions.send(new_id, opts.note)
    end
    local close = if opts.close == nil then h7.settings.get("close_old") == true else opts.close
    if close then
        pcall(h7.sessions.close, old_id)
    end
    return new_id
end

----------------------------------------------------------------------------------------------
-- Wiring

h7.on("user_message", function(_, ctx)
    local pending = ctx.memory.get("session", PENDING_KEY)
    if type(pending) == "string" then
        ctx.memory.delete("session", PENDING_KEY)
        ctx.attach(pending)
        local from = origin[ctx.session]
        if from and last[from] and last[from].to == ctx.session then
            last[from].delivered = #pending
        end
    end
    return nil
end)

h7.command({
    name = "handoff",
    description = "Carry this session into a fresh one: /handoff [--to <backend>] [--quick] [--close] [note], /handoff last",
}, function(args, ctx)
    if type(ctx.session) ~= "string" then
        error({ code = "invalid_argument", message = "/handoff runs in a session" })
    end
    local session = ctx.session :: string
    if trim(args or "") == "last" then
        local l = last[session]
        if not l then
            ctx.notice("no handoff from this session yet")
        else
            local state = if l.delivered then "its first message carried the " .. (if l.quick then "digest" else "summary") .. " (" .. l.delivered .. " bytes)"
                else "the " .. (if l.quick then "digest" else "summary") .. " waits for its first message"
            ctx.notice("handed off to session " .. short(l.to) .. "; " .. state)
        end
        return
    end
    local opts = parse(args)
    if busy[session] then
        error({ code = "busy", message = "this session is already being handed off" })
    end
    if opts.to and ctx.backend and opts.to == ctx.backend.name then
        opts.to = nil
    end
    busy[session] = true
    h7.task.spawn(function()
        local ok, e = pcall(handoff, ctx, opts)
        busy[session] = nil
        if not ok then
            local message = if type(e) == "table" then tostring(e.message) else tostring(e)
            say(ctx, "handoff failed: " .. message, "error")
        end
        return nil
    end, { timeout = 3600000 })
end)
