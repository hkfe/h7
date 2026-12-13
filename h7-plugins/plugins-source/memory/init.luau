-- memory: project notes and decisions, kept by H7 rather than by the agent CLI, so Claude and
-- Codex sessions in the same project see the same notes. The agent records notes through tools;
-- every session gets the pinned and the most recent notes with its first message, and later
-- the notes others added while it ran.

local PREFIX = "memory/n/"       -- project memory: one key per note
local NEXT_KEY = "memory/next"   -- project memory: the last id handed out
local SEEN_KEY = "memory/seen"   -- session memory: the highest note id the session was given
local MAX_NOTES = 500
local MAX_TEXT = 2000
local MAX_TAGS = 8
local PANEL = "notes"

h7.setting("inject", {
    type = "boolean",
    default = true,
    description = "Give each session the project's notes with its first message, then the new ones",
})
h7.setting("recent", {
    type = "number",
    default = 10,
    description = "How many recent notes (besides the pinned ones) a new session gets",
})
h7.setting("budget", {
    type = "number",
    default = 4096,
    description = "The most bytes of notes attached to one message",
})

type Note = { id: number, text: string, tags: { string }, pinned: boolean, at: number, by: string, session: string? }

local panel_session: string? = nil -- the session the open /notes panel shows the project of

----------------------------------------------------------------------------------------------
-- Storage

local function key_of(id: number): string
    return string.format("%s%06d", PREFIX, id)
end

local function opts(session: string?)
    return if session then { session = session } else nil
end

local function load(session: string?): { Note }
    local notes = {}
    for _, key in h7.memory.list("project", PREFIX, opts(session)) do
        local note = h7.memory.get("project", key, opts(session))
        if type(note) == "table" and type(note.id) == "number" and type(note.text) == "string" then
            note.tags = if type(note.tags) == "table" then note.tags else {}
            note.pinned = note.pinned == true
            table.insert(notes, note)
        end
    end
    table.sort(notes, function(a, b)
        return a.id < b.id
    end)
    return notes
end

local function get(session: string?, id: number): Note?
    local note = h7.memory.get("project", key_of(id), opts(session))
    if type(note) == "table" and type(note.text) == "string" then
        note.tags = if type(note.tags) == "table" then note.tags else {}
        note.pinned = note.pinned == true
        return note
    end
    return nil
end

local function put(session: string?, note: Note)
    note.tags = h7.json.array(note.tags)
    h7.memory.set("project", key_of(note.id), note, opts(session))
end

local function clean_tags(tags: any): { string }
    local out, seen = {}, {}
    if type(tags) ~= "table" then
        return out
    end
    for _, tag in tags do
        if type(tag) == "string" then
            local t = string.lower((string.gsub(tag, "[^%w_%-]", "")))
            if t ~= "" and not seen[t] and #out < MAX_TAGS then
                seen[t] = true
                table.insert(out, string.sub(t, 1, 32))
            end
        end
    end
    return out
end

-- `#word`s in a text become tags; the text keeps them.
local function tags_in(text: string): { string }
    local tags = {}
    for tag in string.gmatch(text, "#([%w_%-]+)") do
        if not string.match(tag, "^%d+$") then
            table.insert(tags, tag)
        end
    end
    return clean_tags(tags)
end

local function add(session: string?, text: string, tags: { string }?, pinned: boolean?, by: string): Note
    text = string.gsub(text, "^%s+", "")
    text = string.gsub(text, "%s+$", "")
    if text == "" then
        error({ code = "invalid_argument", message = "a note needs some text" })
    end
    if #text > MAX_TEXT then
        error({ code = "invalid_argument", message = "a note is at most " .. MAX_TEXT .. " bytes; split it" })
    end
    if #h7.memory.list("project", PREFIX, opts(session)) >= MAX_NOTES then
        error({ code = "too_large", message = "this project has " .. MAX_NOTES .. " notes; forget some first" })
    end
    local id = h7.memory.update("project", NEXT_KEY, function(old)
        return (if type(old) == "number" then old else 0) + 1
    end, opts(session))
    local merged = tags_in(text)
    for _, t in clean_tags(tags) do
        if not table.find(merged, t) then
            table.insert(merged, t)
        end
    end
    local note: Note = {
        id = id,
        text = text,
        tags = merged,
        pinned = pinned == true,
        at = h7.now(),
        by = by,
        session = if by == "agent" then session else nil,
    }
    put(session, note)
    return note
end

----------------------------------------------------------------------------------------------
-- Search

local function words(query: string): { string }
    local out = {}
    for w in string.gmatch(string.lower(query), "%S+") do
        table.insert(out, (string.gsub(w, "^#", "")))
    end
    return out
end

local function matches(note: Note, query: { string }): boolean
    local hay = string.lower(note.text .. " " .. table.concat(note.tags, " "))
    for _, w in query do
        if not string.find(hay, w, 1, true) then
            return false
        end
    end
    return true
end

-- Pinned first, then newest first.
local function ranked(notes: { Note }): { Note }
    local out = table.clone(notes)
    table.sort(out, function(a, b)
        if a.pinned ~= b.pinned then
            return a.pinned
        end
        return a.id > b.id
    end)
    return out
end

local function search(session: string?, query: string, limit: number): { Note }
    local q = words(query)
    local out = {}
    for _, note in ranked(load(session)) do
        if matches(note, q) then
            table.insert(out, note)
            if #out >= limit then
                break
            end
        end
    end
    return out
end

----------------------------------------------------------------------------------------------
-- What sessions are given

local function line_of(note: Note): string
    local tags = if #note.tags > 0 then "  [" .. table.concat(note.tags, ", ") .. "]" else ""
    local mark = if note.pinned then " (pinned)" else ""
    return "- #" .. note.id .. mark .. ": " .. note.text .. tags
end

-- The block of notes for a message, within the byte budget; nil when there is nothing to give.
local function block(header: string, notes: { Note }): string?
    if #notes == 0 then
        return nil
    end
    local budget = math.max(256, tonumber(h7.settings.get("budget")) or 4096)
    local lines = { header }
    local used = #header
    local left = 0
    for i, note in notes do
        local line = line_of(note)
        if used + #line + 1 > budget then
            left = #notes - i + 1
            break
        end
        table.insert(lines, line)
        used += #line + 1
    end
    if #lines == 1 then
        return nil
    end
    if left > 0 then
        table.insert(lines, "(" .. left .. " more: use note_search)")
    end
    return table.concat(lines, "\n")
end

-- The notes a session gets with its first message: every pinned one, then the most recent.
local function first_notes(notes: { Note }): { Note }
    local recent = math.max(0, math.floor(tonumber(h7.settings.get("recent")) or 10))
    local out, taken = {}, 0
    for _, note in ranked(notes) do
        if note.pinned then
            table.insert(out, note)
        elseif taken < recent then
            table.insert(out, note)
            taken += 1
        end
    end
    return out
end

local HEADER_FIRST = "Project notes from the memory plugin (decisions and conventions recorded earlier; "
    .. "record new ones with the note_add tool, look up others with note_search):"
local HEADER_NEW = "New project notes from the memory plugin (added since your last message):"

h7.on("user_message", function(_, ctx)
    if not h7.settings.get("inject") then
        return nil
    end
    local seen = ctx.memory.get("session", SEEN_KEY)
    local notes = load(ctx.session)
    local top = 0
    for _, note in notes do
        top = math.max(top, note.id)
    end
    local text
    if type(seen) ~= "number" then
        text = block(HEADER_FIRST, first_notes(notes))
    else
        local fresh = {}
        for _, note in notes do
            -- A note this session's own agent wrote is no news to it.
            if note.id > seen and note.session ~= ctx.session then
                table.insert(fresh, note)
            end
        end
        text = block(HEADER_NEW, ranked(fresh))
    end
    if seen ~= top then
        ctx.memory.set("session", SEEN_KEY, top)
    end
    if text then
        ctx.attach(text)
    end
    return nil
end)

----------------------------------------------------------------------------------------------
-- Panel

local function short_time(ms: number): string
    local age = math.max(0, (h7.now() - ms) / 1000)
    if age < 90 then
        return "now"
    elseif age < 5400 then
        return math.floor(age / 60) .. "m"
    elseif age < 129600 then
        return math.floor(age / 3600) .. "h"
    end
    return math.floor(age / 86400) .. "d"
end

local function widget(session: string)
    local items = {}
    for _, note in ranked(load(session)) do
        local first = string.match(note.text, "^[^\n]*") or note.text
        local text = if note.pinned
            then { { text = "★ ", style = "accent" }, first }
            else { { text = "  ", style = "dim" }, first }
        local hint = "#" .. note.id .. " " .. note.by .. " " .. short_time(note.at)
        table.insert(items, { id = tostring(note.id), text = text, hint = { text = hint, style = "dim" } })
    end
    return { type = "list", items = items, empty = "no notes yet: /remember <text>" }
end

local function refresh_panel()
    if panel_session then
        local ok = pcall(h7.ui.update, PANEL, widget(panel_session))
        if not ok then
            panel_session = nil
        end
    end
end

local function edit_note(session: string, id: number, client: number?)
    local note = get(session, id)
    if not note then
        return
    end
    h7.ui.pick({
        id = "note",
        client = client,
        session = session,
        title = "Note #" .. id,
        items = {
            { label = if note.pinned then "Unpin" else "Pin", hint = "pinned notes go to every new session", value = "pin" },
            { label = "Forget", hint = "delete this note", value = "forget" },
        },
        text = { label = "Edit…", initial = note.text, placeholder = "the note's new text" },
        on_pick = function(value, _)
            local current = get(session, id)
            if not current then
                return
            end
            if value == "pin" then
                current.pinned = not current.pinned
                put(session, current)
            elseif value == "forget" then
                h7.memory.delete("project", key_of(id), opts(session))
            elseif type(value) == "table" and type(value.text) == "string" then
                local text = string.gsub(string.gsub(value.text, "^%s+", ""), "%s+$", "")
                if text ~= "" and #text <= MAX_TEXT then
                    current.text = text
                    current.tags = tags_in(text)
                    put(session, current)
                end
            end
            refresh_panel()
        end,
    })
end

local function open_panel(session: string)
    panel_session = session
    h7.ui.panel({
        id = PANEL,
        region = "sidebar",
        title = "Notes",
        width = 40,
        session = session,
        widget = widget(session),
        on_submit = function(item, ctx)
            local id = tonumber(if type(item) == "table" then item.id else item)
            if id then
                edit_note(session, id, ctx.client)
            end
        end,
    })
end

h7.on("memory_changed", function(change)
    if change.scope == "project" and type(change.key) == "string" and string.sub(change.key, 1, #PREFIX) == PREFIX then
        refresh_panel()
    end
end)

h7.on("session_exited", function(_, ctx)
    if panel_session == ctx.session then
        pcall(h7.ui.remove, PANEL)
        panel_session = nil
    end
    return nil
end)

----------------------------------------------------------------------------------------------
-- Commands

local function need_session(ctx): string
    if type(ctx.session) ~= "string" then
        error({ code = "invalid_argument", message = "run this in a session: notes belong to its project" })
    end
    return ctx.session
end

local function trim(s: string): string
    return (string.gsub(string.gsub(s, "^%s+", ""), "%s+$", ""))
end

local function note_id(arg: string): number
    local id = tonumber((string.gsub(trim(arg), "^#", "")))
    if not id or id < 1 or id % 1 ~= 0 then
        error({ code = "invalid_argument", message = "give a note number, as /notes shows it (#12 or 12)" })
    end
    return id
end

h7.command({ name = "remember", description = "Save a project note (#words become tags; /remember ! <text> pins it)" }, function(args, ctx)
    local session = need_session(ctx)
    local text = trim(args)
    local pinned = false
    if string.sub(text, 1, 2) == "! " then
        pinned, text = true, trim(string.sub(text, 3))
    end
    if text == "" then
        error({ code = "invalid_argument", message = "usage: /remember [!] <text>" })
    end
    local note = add(session, text, nil, pinned, "user")
    ctx.notice("note #" .. note.id .. (if pinned then " saved and pinned" else " saved"))
    refresh_panel()
end)

h7.command({ name = "forget", description = "Delete a project note: /forget <n>" }, function(args, ctx)
    local session = need_session(ctx)
    local id = note_id(args)
    if not get(session, id) then
        error({ code = "not_found", message = "no note #" .. id })
    end
    h7.memory.delete("project", key_of(id), opts(session))
    ctx.notice("note #" .. id .. " forgotten")
    refresh_panel()
end)

local function set_pinned(ctx, arg: string, pinned: boolean)
    local session = need_session(ctx)
    local id = note_id(arg)
    local note = get(session, id)
    if not note then
        error({ code = "not_found", message = "no note #" .. id })
    end
    note.pinned = pinned
    put(session, note)
    ctx.notice("note #" .. id .. (if pinned then " pinned" else " unpinned"))
    refresh_panel()
end

local NOTES_USAGE = "usage: /notes [pin <n> | unpin <n> | find <words> | send]"

h7.command({ name = "notes", description = "Project notes: a panel, or pin, unpin, find, send" }, function(args, ctx)
    local session = need_session(ctx)
    local sub, rest = string.match(trim(args), "^(%S*)%s*(.*)$")
    sub = sub or ""
    rest = rest or ""
    if sub == "" then
        if panel_session == session then
            pcall(h7.ui.remove, PANEL)
            panel_session = nil
        else
            open_panel(session)
        end
        local n = #load(session)
        ctx.notice(if n == 0 then "no notes yet: /remember <text>" else n .. (if n == 1 then " note" else " notes"))
    elseif sub == "pin" then
        set_pinned(ctx, rest, true)
    elseif sub == "unpin" then
        set_pinned(ctx, rest, false)
    elseif sub == "find" then
        local found = search(session, rest, 20)
        if #found == 0 then
            ctx.notice("no note matches " .. rest)
            return
        end
        local lines = {}
        for _, note in found do
            table.insert(lines, line_of(note))
        end
        ctx.notice(table.concat(lines, "\n"))
    elseif sub == "send" then
        local text = block(HEADER_FIRST, ranked(load(session)))
        if not text then
            ctx.notice("no notes to send")
            return
        end
        ctx.attach(text)
        ctx.notice("the notes go with your next message")
    else
        error({ code = "invalid_argument", message = NOTES_USAGE })
    end
end)

----------------------------------------------------------------------------------------------
-- Tools

local function public(note: Note)
    return { id = note.id, text = note.text, tags = h7.json.array(note.tags), pinned = note.pinned, by = note.by }
end

h7.tool({
    name = "note_add",
    description = "Record a project note that every future session (Claude or Codex) will be given: "
        .. "a decision, a convention, a gotcha, a command that works. One fact per note, short and specific.",
    input_schema = {
        type = "object",
        properties = {
            text = { type = "string", description = "The note, one fact, at most 2000 bytes" },
            tags = { type = "array", items = { type = "string" }, description = "A few lowercase tags" },
        },
        required = { "text" },
    },
}, function(input, ctx)
    local session = need_session(ctx)
    if type(input) ~= "table" or type(input.text) ~= "string" then
        error({ code = "invalid_argument", message = "note_add needs a text" })
    end
    local note = add(session, input.text, input.tags, false, "agent")
    refresh_panel()
    return { saved = public(note) }
end)

h7.tool({
    name = "note_search",
    description = "Search this project's notes. Every word of the query must appear in a note's text or tags. "
        .. "An empty query lists the pinned and the newest notes.",
    input_schema = {
        type = "object",
        properties = {
            query = { type = "string", description = "Words to look for; \"\" for the newest notes" },
            limit = { type = "number", description = "At most this many notes (default 20, at most 100)" },
        },
    },
}, function(input, ctx)
    local session = need_session(ctx)
    local query = if type(input) == "table" and type(input.query) == "string" then input.query else ""
    local limit = if type(input) == "table" and type(input.limit) == "number" then input.limit else 20
    limit = math.clamp(math.floor(limit), 1, 100)
    local out = {}
    for _, note in search(session, query, limit) do
        table.insert(out, public(note))
    end
    return { notes = h7.json.array(out) }
end)
