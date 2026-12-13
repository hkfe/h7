-- memory: project notes and decisions, kept by H7 and given to every new session, whichever
-- backend runs it.
--
-- A note is { text, tags, pinned, at, by } under "memory/note/<number>" in project memory, so
-- every session in the project shares it, and it never depends on Claude's or Codex's own memory.

local PREFIX = "memory/note/"
local COUNTER = "memory/next"
local MAX_NOTE = 2000     -- bytes of one note
local MAX_NOTES = 500     -- notes kept per project
local SEARCH_LIMIT = 20   -- notes note_search returns at most

h7.setting("inject", {
    type = "boolean",
    default = true,
    description = "Give each new session the project's notes with its first message",
})
h7.setting("inject_bytes", {
    type = "number",
    default = 4096,
    description = "At most this many bytes of notes go to a new session (pinned first, then the newest)",
})

----------------------------------------------------------------------------------------------
-- The store

local function key(n: number): string
    return string.format("%s%06d", PREFIX, n)
end

local function number_of(k: string): number?
    return tonumber(string.sub(k, #PREFIX + 1))
end

-- Every note of the project, oldest first: { { n, text, tags, pinned, at, by } }.
local function all(memory)
    local notes = {}
    for _, k in memory.list("project", PREFIX) do
        local n = number_of(k)
        local note = memory.get("project", k)
        if n and type(note) == "table" and type(note.text) == "string" then
            note.n = n
            table.insert(notes, note)
        end
    end
    table.sort(notes, function(a, b) return a.n < b.n end)
    return notes
end

-- `#word` in the text become tags (lower case), besides the ones given.
local function tags_of(text: string, given: { string }?): { string }
    local tags, seen = {}, {}
    local function add(tag: string)
        tag = string.lower(tag)
        if tag ~= "" and #tag <= 32 and not seen[tag] then
            seen[tag] = true
            table.insert(tags, tag)
        end
    end
    for _, tag in given or {} do
        if type(tag) == "string" then
            add((string.gsub(tag, "^#", "")))
        end
    end
    for tag in string.gmatch(text, "#([%w_%-]+)") do
        add(tag)
    end
    return tags
end

local function add(memory, text: string, opts): number
    text = string.match(text, "^%s*(.-)%s*$") or ""
    if text == "" then
        error({ code = "invalid_argument", message = "a note needs some text" })
    end
    if #text > MAX_NOTE then
        error({ code = "invalid_argument", message = string.format("a note is at most %d bytes", MAX_NOTE) })
    end
    if #memory.list("project", PREFIX) >= MAX_NOTES then
        error({ code = "limit", message = string.format("this project has %d notes; /forget some first", MAX_NOTES) })
    end
    local n = memory.update("project", COUNTER, function(old)
        return (if type(old) == "number" then old else 0) + 1
    end)
    memory.set("project", key(n), {
        text = text,
        tags = h7.json.array(tags_of(text, opts.tags)),
        pinned = opts.pinned == true,
        at = h7.now(),
        by = opts.by,
    })
    return n
end

local function get(memory, n: number)
    local note = memory.get("project", key(n))
    if type(note) ~= "table" then
        error({ code = "not_found", message = "no note #" .. n })
    end
    note.n = n
    return note
end

local function line(note): string
    local mark = if note.pinned then "[pinned] " else ""
    return string.format("#%d %s%s", note.n, mark, note.text)
end

-- Notes whose text or tags hold every word of `query` (case ignored), newest first.
local function search(notes, query: string)
    local words = {}
    for word in string.gmatch(string.lower(query), "%S+") do
        table.insert(words, (string.gsub(word, "^#", "")))
    end
    local found = {}
    for i = #notes, 1, -1 do
        local note = notes[i]
        local hay = string.lower(note.text .. " " .. table.concat(note.tags or {}, " "))
        local all_found = true
        for _, word in words do
            if not string.find(hay, word, 1, true) then
                all_found = false
                break
            end
        end
        if all_found then
            table.insert(found, note)
        end
    end
    return found
end

----------------------------------------------------------------------------------------------
-- What a new session gets

-- Pinned notes first, then the newest, within `limit` bytes; nil when there are none.
local function briefing(notes, limit: number): string?
    if #notes == 0 then
        return nil
    end
    local order = {}
    for _, note in notes do
        if note.pinned then
            table.insert(order, note)
        end
    end
    for i = #notes, 1, -1 do
        if not notes[i].pinned then
            table.insert(order, notes[i])
        end
    end
    local head = "Project notes from the memory plugin (recorded by the user and earlier sessions; "
        .. "note_add records a new one, note_search finds more):"
    local out = { head }
    local size = #head
    local left = 0
    for i, note in order do
        local text = "- " .. line(note)
        if size + #text + 1 > limit then
            left = #order - i + 1
            break
        end
        table.insert(out, text)
        size += #text + 1
    end
    if #out == 1 then
        return nil
    end
    if left > 0 then
        table.insert(out, string.format("(%d older notes not shown)", left))
    end
    return table.concat(out, "\n")
end

-- The first message of every session carries the briefing. A plugin reload in the middle of a
-- session gives it nothing new: only turn 1 counts.
h7.on("user_message", function(event, ctx)
    if event.turn ~= 1 or not h7.settings.get("inject") then
        return nil
    end
    local limit = h7.settings.get("inject_bytes")
    if type(limit) ~= "number" or limit < 256 then
        limit = 4096
    end
    local text = briefing(all(ctx.memory), math.min(limit, 32768))
    if text then
        ctx.attach(text)
    end
    return nil
end)

----------------------------------------------------------------------------------------------
-- Commands

local function words_and_flags(args: string)
    local pinned = false
    local rest = args
    while true do
        local flag, after = string.match(rest, "^%s*(%-%-%S+)%s*(.-)$")
        if flag == "--pin" then
            pinned = true
            rest = after
        else
            break
        end
    end
    return rest, pinned
end

local function number_arg(args: string, usage: string): number
    local n = tonumber((string.gsub(string.match(args, "^%s*(%S*)") or "", "^#", "")))
    if not n then
        error({ code = "invalid_argument", message = usage })
    end
    return n
end

h7.command("remember", {
    description = "Save a project note every new session gets (--pin keeps it first)",
    args = { { name = "text", type = "rest", description = "[--pin] <text>; #words become tags" } },
}, function(args, ctx)
    local text, pinned = words_and_flags(args.text or "")
    local n = add(ctx.memory, text, { pinned = pinned, by = "user" })
    ctx.notice(string.format("remembered #%d%s", n, if pinned then " (pinned)" else ""))
end)

h7.command("forget", {
    description = "Delete a project note",
    args = { { name = "number", type = "string", description = "the note's number, from /notes" } },
}, function(args, ctx)
    local n = number_arg(args.number or "", "usage: /forget <number>")
    local note = get(ctx.memory, n)
    ctx.memory.delete("project", key(n))
    ctx.notice("forgot " .. line(note))
end)

local function set_pinned(memory, n: number, pinned: boolean)
    local note = get(memory, n)
    note.pinned = pinned
    note.n = nil
    memory.set("project", key(n), note)
    note.n = n
    return note
end

h7.command("pin", {
    description = "Pin a note (it goes first to new sessions), or unpin it",
    args = { { name = "number", type = "string", description = "the note's number, from /notes" } },
}, function(args, ctx)
    local n = number_arg(args.number or "", "usage: /pin <number>")
    local note = get(ctx.memory, n)
    note = set_pinned(ctx.memory, n, not note.pinned)
    ctx.notice((if note.pinned then "pinned " else "unpinned ") .. line(note))
end)

h7.command("notes", {
    description = "List the project notes (with words: only the matching ones)",
    args = { { name = "query", type = "rest", optional = true } },
}, function(args, ctx)
    local notes = all(ctx.memory)
    local query = args.query or ""
    local shown = if query ~= "" then search(notes, query) else notes
    if #shown == 0 then
        ctx.notice(if query ~= "" then "no note matches " .. query else "no notes yet; /remember <text> adds one")
        return
    end
    local items = {}
    for i, note in shown do
        items[i] = {
            id = tostring(note.n),
            text = note.text,
            hint = "#" .. note.n .. (if note.pinned then " · pinned" else "") .. (if note.by == "agent" then " · agent" else ""),
        }
    end
    local opened = pcall(ctx.overlay, {
        id = "notes",
        title = string.format("%d notes · Enter: pin, unpin or forget", #shown),
        widget = { type = "picker", placeholder = "filter", items = items },
        on_submit = function(id, octx)
            local n = tonumber(id)
            if not n then
                return
            end
            local ok, note = pcall(get, octx.memory, n)
            if not ok then
                return
            end
            h7.ui.pick({
                client = octx.client,
                title = line(note),
                items = {
                    { label = if note.pinned then "Unpin" else "Pin", value = "pin" },
                    { label = "Forget", value = "forget" },
                    { label = "Cancel", value = "cancel" },
                },
                on_pick = function(choice, pctx)
                    if choice == "pin" then
                        local changed = set_pinned(pctx.memory, n, not note.pinned)
                        pctx.notify((if changed.pinned then "pinned #" else "unpinned #") .. n)
                    elseif choice == "forget" then
                        pctx.memory.delete("project", key(n))
                        pctx.notify("forgot #" .. n)
                    end
                end,
            })
        end,
    })
    if not opened then
        local lines = {}
        for _, note in shown do
            table.insert(lines, line(note))
        end
        ctx.notice(table.concat(lines, "\n"))
    end
end)

----------------------------------------------------------------------------------------------
-- Tools

h7.tool({
    name = "note_add",
    description = "Record a fact about this project that future sessions should know: a convention, "
        .. "a decision and its reason, a command that works, a pitfall. One fact per note, short "
        .. "and specific. Every new session in the project receives the notes.",
    input_schema = {
        type = "object",
        properties = {
            text = { type = "string", description = "The note, at most 2000 bytes" },
            tags = { type = "array", items = { type = "string" }, description = "Optional tags" },
        },
        required = { "text" },
    },
}, function(input, ctx)
    local n = add(ctx.memory, input.text or "", { tags = input.tags, by = "agent" })
    return { number = n }
end)

h7.tool({
    name = "note_search",
    description = "Search this project's notes. Every word of the query must appear in the note "
        .. "or its tags (case ignored). An empty query lists the newest notes.",
    input_schema = {
        type = "object",
        properties = { query = { type = "string" } },
    },
}, function(input, ctx)
    local found = search(all(ctx.memory), if type(input.query) == "string" then input.query else "")
    local out = {}
    for i, note in found do
        if i > SEARCH_LIMIT then
            break
        end
        table.insert(out, {
            number = note.n,
            text = note.text,
            tags = h7.json.array(note.tags or {}),
            pinned = note.pinned == true,
        })
    end
    return { notes = h7.json.array(out), total = #found }
end)
