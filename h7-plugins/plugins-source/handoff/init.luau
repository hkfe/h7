-- handoff: carry the work of a long session into a fresh one. The current agent writes a
-- summary in a fixed shape; a new session in the same folder starts from it, and the window
-- switches to it.

local SUMMARY_TIMEOUT = 15 * 60 * 1000 -- how long the summary may take
local MAX_SUMMARY = 24 * 1024          -- bytes of summary passed on

-- Modes in which a backend's agent asks before it edits a file or runs a command: the ones a
-- plugin may start a session in without the user's allow_modes grant.
local ASKING_DEFAULT = { codex = "read-only" }

h7.setting("instructions", {
    type = "string",
    default = "",
    description = "Extra instructions for the summary (\"keep it under 300 words\", ...)",
})
h7.setting("close_old", {
    type = "boolean",
    default = false,
    description = "Close the old session once the new one has started",
})

local SUMMARY_PROMPT = [[From the handoff plugin: the user is moving this work to a fresh session. Write a handoff summary for the agent that takes over, in exactly these sections, and do nothing else (no tool calls, no changes):

## Goal
What the user wants, in their terms.

## Decisions
What was decided and why, including approaches that were tried and dropped.

## State of the code
What is done, what is half done, whether it builds and the tests pass.

## Files touched
Paths, one line each on what changed.

## Open problems
Bugs, questions, anything uncertain.

## Next step
The single next thing to do.]]

local busy = {} -- sessions with a handoff in progress

local function shorten(text: string, max: number): string
    if #text <= max then
        return text
    end
    return string.sub(text, 1, max) .. "\n\n(summary cut at " .. max .. " bytes)"
end

-- The text of the session's last assistant message, from its history: for a turn that ended
-- without a result text.
local function last_answer(session: string, from_seq: number): string?
    local ok, items = pcall(h7.sessions.history, session, from_seq, 1000)
    if not ok then
        return nil
    end
    local parts = {}
    for _, item in items do
        local e = item.event
        if e.type == "assistant_text" and not e.partial and type(e.text) == "string" then
            table.insert(parts, e.text)
        end
    end
    if #parts == 0 then
        return nil
    end
    return table.concat(parts, "\n\n")
end

-- Starts the new session in the old one's folder. The old one's mode is kept when a plugin may
-- start a session in it; otherwise the backend's asking default is used, and said.
local function start(backend: string, cwd: string, mode: string?, prompt: string, labels)
    local function create(m: string?)
        return pcall(h7.sessions.create, {
            backend = backend,
            cwd = cwd,
            prompt = prompt,
            permission_mode = m,
            labels = labels,
        })
    end
    if mode then
        local ok, id = create(mode)
        if ok then
            return id, mode, nil
        end
    end
    local fallback = ASKING_DEFAULT[backend]
    local ok, id = create(fallback)
    if not ok then
        error(id)
    end
    local note = nil
    if mode and mode ~= fallback then
        note = string.format(
            "the new session runs in %s, not %s: a plugin starts sessions only in a mode that asks, unless [plugins.handoff] allow_modes grants more",
            fallback or "the backend's default mode", mode
        )
    end
    return id, fallback, note
end

local function parse(args: string)
    local to = nil
    local rest = args
    local flag, value, after = string.match(rest, "^%s*(%-%-to)%s+(%S+)%s*(.-)$")
    if flag then
        to = value
        rest = after
    end
    local note = string.match(rest, "^%s*(.-)%s*$") or ""
    return to, (if note ~= "" then note else nil)
end

h7.command("handoff", {
    description = "Summarise this session into a fresh one and switch to it (--to <backend>)",
    args = {
        { name = "note", type = "rest", optional = true, description = "[--to claude|codex] [note for the next agent]" },
    },
}, function(args, ctx)
    local old = ctx.session
    if busy[old] then
        error({ code = "invalid_argument", message = "a handoff from this session is already in progress" })
    end
    local to, note = parse(args.note or "")
    local me = h7.sessions.get(old)
    local backend = to or me.backend
    busy[old] = true
    ctx.notice(if me.state == "running"
        then "handoff: the summary is asked for once the current turn ends"
        else "handoff: asking this session for a summary")
    h7.task.spawn(function()
        local extra = h7.settings.get("instructions")
        local prompt = SUMMARY_PROMPT
        if type(extra) == "string" and extra ~= "" then
            prompt ..= "\n\n" .. extra
        end
        local from_seq = me.last_seq + 1
        local turn = h7.sessions.send(old, prompt)
        local done = h7.sessions.wait(old, { turn = turn, timeout = SUMMARY_TIMEOUT })
        if done.is_error then
            ctx.notice("handoff stopped: the summary turn failed" .. (if done.result then ": " .. done.result else ""), "warn")
            return
        end
        local summary = if type(done.result) == "string" and done.result ~= "" then done.result else last_answer(old, from_seq)
        if not summary then
            ctx.notice("handoff stopped: the session gave no summary", "warn")
            return
        end
        local opening = string.format(
            "From the handoff plugin: you are taking over work from another session (%s, %s). Its handoff summary follows. "
                .. "Check the current state of the files before you rely on it, then carry on with the next step.\n\n%s",
            old, me.backend, shorten(summary, MAX_SUMMARY)
        )
        if note then
            opening ..= "\n\nThe user adds: " .. note
        end
        local new, mode, warning = start(backend, me.cwd, me.mode, opening, { role = "handoff", ["handed-off-from"] = old })
        pcall(h7.sessions.label, old, { ["handed-off-to"] = new })
        -- The window that ran /handoff shows the new session (a command from a script has none).
        pcall(ctx.switch_session, new)
        ctx.notice(string.format("handed off to %s (%s%s)", new, backend, if mode then ", " .. mode else ""))
        if warning then
            ctx.notice(warning, "warn")
        end
        if h7.settings.get("close_old") then
            pcall(h7.sessions.close, old)
        end
    end, {
        timeout = SUMMARY_TIMEOUT + 60 * 1000,
        finally = function(outcome)
            busy[old] = nil
            if type(outcome) == "table" and outcome.status and outcome.status ~= "done" then
                local why = outcome.error
                if type(why) == "table" then
                    why = why.message
                end
                pcall(ctx.notice, "handoff stopped: " .. tostring(why or outcome.status), "warn")
            end
        end,
    })
end)
