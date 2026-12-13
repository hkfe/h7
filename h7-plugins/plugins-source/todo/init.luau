-- todo: the agent's plan as a live sidebar list. The agent keeps it with the todo_write tool (the
-- same for Claude and Codex); Claude's TodoWrite and Codex's plan updates are mirrored into it too.
-- Your own items (/todo add) go to the agent with your next message.

local KEY = "todo/items" -- session memory: the list
local MAX_ITEMS = 50
local MAX_TEXT = 300
local MAX_SLOTS = 4      -- panels, one per recently updated session; the host allows 8

h7.setting("mirror", {
    type = "boolean",
    default = true,
    description = "Also show Claude's TodoWrite list and Codex's plan updates",
})
h7.setting("panel", {
    type = "boolean",
    default = true,
    description = "Show the list in a sidebar panel while it has items",
})

type Item = { id: number, text: string, status: string, by: string }

local STATUS = { pending = true, in_progress = true, done = true }
local hidden: { [string]: boolean } = {}                      -- sessions whose panel the user closed
local panels: { [string]: { id: string, used: number } } = {} -- session -> its panel slot
local pending_user: { [string]: { string } } = {}             -- items to tell the agent about

----------------------------------------------------------------------------------------------
-- The list

local function load(session: string): { Item }
    local list = h7.memory.get("session", KEY, { session = session })
    if type(list) ~= "table" then
        return {}
    end
    local out = {}
    for _, item in list do
        if type(item) == "table" and type(item.text) == "string" and STATUS[item.status] then
            table.insert(out, item)
        end
    end
    return out
end

local function save(session: string, list: { Item })
    h7.memory.set("session", KEY, h7.json.array(list), { session = session })
end

local function trim(s: string): string
    return (string.gsub(string.gsub(s, "^%s+", ""), "%s+$", ""))
end

local function normal_status(s: any): string?
    if type(s) ~= "string" then
        return nil
    end
    s = string.lower(s)
    if s == "pending" or s == "todo" or s == "open" then
        return "pending"
    elseif s == "in_progress" or s == "inprogress" or s == "in-progress" or s == "active" or s == "doing" then
        return "in_progress"
    elseif s == "done" or s == "completed" or s == "complete" then
        return "done"
    end
    return nil
end

local function next_id(list: { Item }): number
    local top = 0
    for _, item in list do
        top = math.max(top, item.id)
    end
    return top + 1
end

-- Replaces the agent's list with `entries` ({ text, status }), keeping ids of unchanged texts and
-- the user's items the agent left out.
local function replace(session: string, entries: { { text: string, status: string } }, by: string): { Item }
    local old = load(session)
    local by_text = {}
    for _, item in old do
        by_text[item.text] = item
    end
    local list, taken = {}, {}
    local id = next_id(old)
    for _, e in entries do
        local before = by_text[e.text]
        local item: Item
        if before and not taken[before.id] then
            taken[before.id] = true
            item = { id = before.id, text = e.text, status = e.status, by = before.by }
        else
            item = { id = id, text = e.text, status = e.status, by = by }
            id += 1
        end
        table.insert(list, item)
    end
    for _, item in old do
        if item.by == "user" and not taken[item.id] and item.status ~= "done" then
            table.insert(list, item)
        end
    end
    save(session, list)
    return list
end

local function counts(list: { Item }): (number, number)
    local done = 0
    for _, item in list do
        if item.status == "done" then
            done += 1
        end
    end
    return done, #list
end

----------------------------------------------------------------------------------------------
-- The panel

local MARK = { pending = "○ ", in_progress = "▸ ", done = "✓ " }
local STYLE = { pending = "text", in_progress = "accent", done = "dim" }

local function widget(list: { Item })
    local items = {}
    for _, item in list do
        local hint = if item.by == "user" then { text = "you", style = "dim" } else nil
        table.insert(items, {
            id = tostring(item.id),
            text = { { text = MARK[item.status], style = STYLE[item.status] }, { text = item.text, style = STYLE[item.status] } },
            hint = hint,
        })
    end
    return { type = "list", items = items, empty = "nothing to do" }
end

local function title(list: { Item }): string
    local done, total = counts(list)
    return "Todo " .. done .. "/" .. total
end

local function remove_panel(session: string)
    local p = panels[session]
    if p then
        pcall(h7.ui.remove, p.id)
        panels[session] = nil
    end
end

local function slot_for(session: string)
    local p = panels[session]
    if p then
        return p, false
    end
    local used, oldest = {}, nil
    for other, q in panels do
        used[q.id] = true
        if oldest == nil or q.used < panels[oldest].used then
            oldest = other
        end
    end
    local slot = nil
    for i = 1, MAX_SLOTS do
        if not used["todo" .. i] then
            slot = "todo" .. i
            break
        end
    end
    if slot == nil and oldest then
        slot = panels[oldest].id
        panels[oldest] = nil
    end
    p = { id = slot :: string, used = 0 }
    panels[session] = p
    return p, true
end

local edit_item -- defined below

local function refresh(session: string)
    h7.status_changed()
    local list = load(session)
    if #list == 0 or hidden[session] or not h7.settings.get("panel") then
        remove_panel(session)
        return
    end
    local p = slot_for(session)
    p.used = h7.now()
    -- A new title needs a new panel spec; ui.update replaces only the widget.
    pcall(h7.ui.panel, {
        id = p.id,
        region = "sidebar",
        title = title(list),
        width = 36,
        order = 20,
        session = session,
        widget = widget(list),
        on_submit = function(item, ctx)
            local id = tonumber(if type(item) == "table" then item.id else item)
            if id then
                edit_item(session, id, ctx.client)
            end
        end,
    })
end

local function set_status(session: string, id: number, status: string?): Item?
    local list = load(session)
    for i, item in list do
        if item.id == id then
            if status then
                item.status = status
            else
                table.remove(list, i)
            end
            save(session, list)
            refresh(session)
            return item
        end
    end
    return nil
end

edit_item = function(session: string, id: number, client: number?)
    h7.ui.pick({
        id = "todo-item",
        client = client,
        session = session,
        title = "Todo item",
        items = {
            { label = "Done", value = "done" },
            { label = "In progress", value = "in_progress" },
            { label = "Pending", value = "pending" },
            { label = "Remove", value = "remove" },
        },
        on_pick = function(value, _)
            set_status(session, id, if value == "remove" then nil else value)
        end,
    })
end

----------------------------------------------------------------------------------------------
-- What the agent sees

local function list_text(list: { Item }): string
    if #list == 0 then
        return "(empty)"
    end
    local lines = {}
    for _, item in list do
        local who = if item.by == "user" then " (added by the user)" else ""
        table.insert(lines, "[" .. item.status .. "] " .. item.text .. who)
    end
    return table.concat(lines, "\n")
end

local function public(list: { Item })
    local out = {}
    for _, item in list do
        table.insert(out, { text = item.text, status = item.status, by = item.by })
    end
    return h7.json.array(out)
end

h7.on("user_message", function(_, ctx)
    local added = pending_user[ctx.session]
    if added and #added > 0 then
        pending_user[ctx.session] = nil
        local lines = { "[todo plugin] The user added to your todo list (keep these in your todo_write list until they are done):" }
        for _, text in added do
            table.insert(lines, "- " .. text)
        end
        ctx.attach(table.concat(lines, "\n"))
    end
    return nil
end)

h7.tool({
    name = "todo_write",
    description = "Replace your todo list for this task; the user sees it as a live panel. Send the whole list "
        .. "every time, in order, each item { text, status } with status pending, in_progress or done. Keep one "
        .. "item in_progress while you work on it. Keep the items the user added until they are done.",
    input_schema = {
        type = "object",
        properties = {
            items = {
                type = "array",
                items = {
                    type = "object",
                    properties = {
                        text = { type = "string" },
                        status = { type = "string", enum = { "pending", "in_progress", "done" } },
                    },
                    required = { "text", "status" },
                },
            },
        },
        required = { "items" },
    },
}, function(input, ctx)
    if type(ctx.session) ~= "string" then
        error({ code = "invalid_argument", message = "todo_write runs in an agent's session" })
    end
    if type(input) ~= "table" or type(input.items) ~= "table" then
        error({ code = "invalid_argument", message = "todo_write needs items: [{ text, status }]" })
    end
    if #input.items > MAX_ITEMS then
        error({ code = "invalid_argument", message = "at most " .. MAX_ITEMS .. " items" })
    end
    local entries = {}
    for i, e in input.items do
        local status = if type(e) == "table" then normal_status(e.status) else nil
        local text = if type(e) == "table" and type(e.text) == "string" then trim(e.text) else ""
        if text == "" or not status then
            error({ code = "invalid_argument", message = "item " .. i .. " needs a text and a status (pending, in_progress or done)" })
        end
        table.insert(entries, { text = string.sub(text, 1, MAX_TEXT), status = status })
    end
    local list = replace(ctx.session, entries, "agent")
    refresh(ctx.session)
    local done, total = counts(list)
    return { saved = total, done = done, items = public(list) }
end)

h7.tool({
    name = "todo_read",
    description = "Read your todo list for this session, including the items the user added.",
    input_schema = { type = "object", properties = {} },
}, function(_, ctx)
    if type(ctx.session) ~= "string" then
        error({ code = "invalid_argument", message = "todo_read runs in an agent's session" })
    end
    return { items = public(load(ctx.session)) }
end)

h7.status(function(ctx)
    local list = load(ctx.session)
    if #list == 0 then
        return nil
    end
    local done, total = counts(list)
    return "todo " .. done .. "/" .. total
end)

----------------------------------------------------------------------------------------------
-- Mirrors: Claude's TodoWrite and Codex's plan

h7.on("tool_call", function(event, ctx)
    if event.name ~= "TodoWrite" or not h7.settings.get("mirror") then
        return nil
    end
    local todos = if type(event.input) == "table" then event.input.todos else nil
    if type(todos) ~= "table" then
        return nil
    end
    local entries = {}
    for _, t in todos do
        if type(t) == "table" and type(t.content) == "string" and normal_status(t.status) then
            table.insert(entries, { text = string.sub(trim(t.content), 1, MAX_TEXT), status = normal_status(t.status) :: string })
        end
    end
    replace(ctx.session, entries, "agent")
    refresh(ctx.session)
    return nil
end)

h7.on("raw", function(event, ctx)
    local data = event.data
    if not h7.settings.get("mirror") or type(data) ~= "table" or data.method ~= "turn/plan/updated" then
        return nil
    end
    local plan = if type(data.params) == "table" then data.params.plan else nil
    if type(plan) ~= "table" then
        return nil
    end
    local entries = {}
    for _, step in plan do
        if type(step) == "table" and type(step.step) == "string" and normal_status(step.status) then
            table.insert(entries, { text = string.sub(trim(step.step), 1, MAX_TEXT), status = normal_status(step.status) :: string })
        end
    end
    replace(ctx.session, entries, "agent")
    refresh(ctx.session)
    return nil
end)

h7.on("session_exited", function(_, ctx)
    remove_panel(ctx.session)
    hidden[ctx.session] = nil
    pending_user[ctx.session] = nil
    return nil
end)

----------------------------------------------------------------------------------------------
-- /todo

local USAGE = "usage: /todo [add <text> | done <n> | undo <n> | rm <n> | clear]"

local function nth(session: string, arg: string): Item
    local n = tonumber((string.gsub(trim(arg), "^#", "")))
    local list = load(session)
    if not n or not list[n] then
        error({ code = "invalid_argument", message = "give an item's number, 1 to " .. #list })
    end
    return list[n]
end

h7.command({ name = "todo", description = "The todo list: show or hide the panel, add <text>, done <n>, undo <n>, rm <n>, clear" }, function(args, ctx)
    if type(ctx.session) ~= "string" then
        error({ code = "invalid_argument", message = "/todo runs in a session" })
    end
    local session = ctx.session :: string
    local sub, rest = string.match(trim(args or ""), "^(%S*)%s*(.*)$")
    sub, rest = sub or "", rest or ""
    if sub == "" then
        local list = load(session)
        hidden[session] = not hidden[session] and panels[session] ~= nil
        refresh(session)
        local lines = {}
        for i, item in list do
            table.insert(lines, i .. ". " .. MARK[item.status] .. item.text .. (if item.by == "user" then " (you)" else ""))
        end
        ctx.notice(if #list == 0 then "the todo list is empty" else table.concat(lines, "\n"))
    elseif sub == "add" then
        local text = string.sub(trim(rest), 1, MAX_TEXT)
        if text == "" then
            error({ code = "invalid_argument", message = "usage: /todo add <text>" })
        end
        local list = load(session)
        if #list >= MAX_ITEMS then
            error({ code = "too_large", message = "the list has " .. MAX_ITEMS .. " items" })
        end
        table.insert(list, { id = next_id(list), text = text, status = "pending", by = "user" })
        save(session, list)
        local queue = pending_user[session] or {}
        table.insert(queue, text)
        pending_user[session] = queue
        hidden[session] = nil
        refresh(session)
        ctx.notice("added; the agent hears about it with your next message")
    elseif sub == "done" or sub == "undo" then
        local item = nth(session, rest)
        set_status(session, item.id, if sub == "done" then "done" else "pending")
        ctx.notice((if sub == "done" then "done: " else "pending again: ") .. item.text)
    elseif sub == "rm" then
        local item = nth(session, rest)
        set_status(session, item.id, nil)
        ctx.notice("removed: " .. item.text)
    elseif sub == "clear" then
        local kept = {}
        for _, item in load(session) do
            if item.status ~= "done" then
                table.insert(kept, item)
            end
        end
        save(session, kept)
        refresh(session)
        ctx.notice("cleared the done items")
    else
        error({ code = "invalid_argument", message = USAGE })
    end
end)
