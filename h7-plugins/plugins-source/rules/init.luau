-- rules: per-project instructions given to every session, whichever backend runs it. Rules come
-- from the project's .h7/rules.md, from your own rules file, from /rules add, and (for the other
-- backend) from CLAUDE.md or AGENTS.md, so Claude and Codex sessions follow the same rules.

local ADDED_PREFIX = "rules/r/"   -- project memory: one key per rule added with /rules add
local NEXT_KEY = "rules/next"
local GIVEN_KEY = "rules/given"   -- session memory: the hash of the rules the session was given
local MAX_RULE = 1000
local MAX_ADDED = 100

-- Each backend's own instruction file, which it reads by itself; the other backend gets it from us.
local NATIVE = { { "claude", "CLAUDE.md" }, { "codex", "AGENTS.md" } }

h7.setting("bridge", {
    type = "boolean",
    default = true,
    description = "Give Codex sessions the project's CLAUDE.md and Claude sessions its AGENTS.md",
})
h7.setting("budget", {
    type = "number",
    default = 12288,
    description = "The most bytes of rules attached to one message",
})
h7.setting("follow", {
    type = "boolean",
    default = true,
    description = "When the rules change, give running sessions the new rules with their next message",
})

type Rule = { id: number, text: string, at: number }
type Part = { title: string, text: string }

----------------------------------------------------------------------------------------------
-- Paths

local function join(dir: string, name: string): string
    if string.match(dir, "[/\\]$") then
        return dir .. name
    end
    return dir .. "/" .. name
end

local function parent(dir: string): string?
    local up = string.match(dir, "^(.*)[/\\][^/\\]+[/\\]?$")
    if up == nil or up == "" then
        return nil
    end
    if string.match(up, "^%a:$") then
        return up .. "\\"
    end
    return up
end

local function exists(path: string): boolean
    local ok, found = pcall(h7.fs.exists, path)
    return ok and found == true
end

local function read(path: string): string?
    if not exists(path) then
        return nil
    end
    local ok, text = pcall(h7.fs.read, path)
    if not ok or type(text) ~= "string" then
        return nil
    end
    text = string.gsub(string.gsub(text, "\r\n", "\n"), "^%s+", "")
    text = string.gsub(text, "%s+$", "")
    return if text == "" then nil else text
end

local function project_of(cwd: string): string
    local dir: string? = cwd
    while dir do
        if exists(join(dir, ".git")) then
            return dir
        end
        dir = parent(dir)
    end
    return cwd
end

----------------------------------------------------------------------------------------------
-- Added rules

local function key_of(id: number): string
    return string.format("%s%04d", ADDED_PREFIX, id)
end

local function added(session: string): { Rule }
    local out = {}
    for _, key in h7.memory.list("project", ADDED_PREFIX, { session = session }) do
        local r = h7.memory.get("project", key, { session = session })
        if type(r) == "table" and type(r.id) == "number" and type(r.text) == "string" then
            table.insert(out, r)
        end
    end
    table.sort(out, function(a, b)
        return a.id < b.id
    end)
    return out
end

----------------------------------------------------------------------------------------------
-- Gathering

-- The rules of a session's project, in order, each part with where it came from.
local function gather(session: string): { Part }
    local info = h7.sessions.get(session)
    local project = project_of(info.cwd)
    local parts = {}
    local text = read(join(join(project, ".h7"), "rules.md"))
    if text then
        table.insert(parts, { title = ".h7/rules.md (the project's rules)", text = text })
    end
    local list = added(session)
    if #list > 0 then
        local lines = {}
        for i, r in list do
            table.insert(lines, i .. ". " .. r.text)
        end
        table.insert(parts, { title = "added with /rules add", text = table.concat(lines, "\n") })
    end
    local mine = read(join(join(h7.home, "profile"), "rules.md")) or read(join(h7.home, "rules.md"))
    if mine then
        table.insert(parts, { title = "the user's rules for every project", text = mine })
    end
    if h7.settings.get("bridge") then
        for _, native in NATIVE do
            local backend, file = native[1], native[2]
            if backend ~= info.backend then
                local other = read(join(project, file))
                if other then
                    local title = file .. " (written for " .. backend .. "; this session runs " .. info.backend .. ")"
                    table.insert(parts, { title = title, text = other })
                end
            end
        end
    end
    return parts
end

-- djb2, enough to tell whether the rules changed.
local function hash(text: string): string
    local h = 5381
    for i = 1, #text do
        h = (h * 33 + string.byte(text, i)) % 4294967296
    end
    return string.format("%08x:%d", h, #text)
end

local function render(parts: { Part }, header: string): string?
    if #parts == 0 then
        return nil
    end
    local budget = math.max(1024, tonumber(h7.settings.get("budget")) or 12288)
    local out = { header }
    local used = #header
    for _, p in parts do
        local block = "\n\n## From " .. p.title .. "\n\n" .. p.text
        if used + #block > budget then
            local room = budget - used - 80
            if room > 200 then
                table.insert(out, string.sub(block, 1, room) .. "\n[… cut by the rules plugin; /rules shows them all]")
            else
                table.insert(out, "\n\n[" .. p.title .. " left out: over the rules plugin's budget]")
            end
            break
        end
        table.insert(out, block)
        used += #block
    end
    return table.concat(out)
end

local HEADER = "[rules plugin] The rules for this project. Follow them in this session unless the user says otherwise."
local HEADER_CHANGED = "[rules plugin] The rules for this project changed. These replace the ones you were given before."

h7.on("user_message", function(_, ctx)
    local ok, parts = pcall(gather, ctx.session)
    if not ok then
        return nil
    end
    local body = render(parts, "") or ""
    local now = hash(body)
    local given = ctx.memory.get("session", GIVEN_KEY)
    if given == now then
        return nil
    end
    if type(given) == "string" and not h7.settings.get("follow") then
        return nil
    end
    ctx.memory.set("session", GIVEN_KEY, now)
    if body == "" then
        if type(given) == "string" and given ~= hash("") then
            ctx.attach("[rules plugin] This project no longer has rules; forget the ones you were given before.")
        end
        return nil
    end
    local had = type(given) == "string" and given ~= hash("")
    local text = render(parts, if had then HEADER_CHANGED else HEADER)
    if text then
        ctx.attach(text)
    end
    return nil
end)

----------------------------------------------------------------------------------------------
-- Commands

local function trim(s: string): string
    return (string.gsub(string.gsub(s, "^%s+", ""), "%s+$", ""))
end

local USAGE = "usage: /rules [add <text> | rm <n> | send]"

h7.command({ name = "rules", description = "This project's rules: show, add <text>, rm <n>, send" }, function(args, ctx)
    if type(ctx.session) ~= "string" then
        error({ code = "invalid_argument", message = "run /rules in a session: rules belong to its project" })
    end
    local session = ctx.session :: string
    local sub, rest = string.match(trim(args or ""), "^(%S*)%s*(.*)$")
    sub, rest = sub or "", rest or ""
    if sub == "" then
        local text = render(gather(session), "rules for this project:")
        ctx.notice(text or "no rules for this project: /rules add <text>, or write .h7/rules.md")
    elseif sub == "add" then
        local text = trim(rest)
        if text == "" then
            error({ code = "invalid_argument", message = "usage: /rules add <text>" })
        end
        if #text > MAX_RULE then
            error({ code = "invalid_argument", message = "a rule is at most " .. MAX_RULE .. " bytes" })
        end
        if #added(session) >= MAX_ADDED then
            error({ code = "too_large", message = "this project has " .. MAX_ADDED .. " added rules; remove some, or move them to .h7/rules.md" })
        end
        local id = h7.memory.update("project", NEXT_KEY, function(old)
            return (if type(old) == "number" then old else 0) + 1
        end, { session = session })
        h7.memory.set("project", key_of(id), { id = id, text = text, at = h7.now() }, { session = session })
        ctx.notice("rule " .. #added(session) .. " added; sessions in this project get it with their next message")
    elseif sub == "rm" then
        local n = tonumber((string.gsub(trim(rest), "^#", "")))
        local list = added(session)
        if not n or not list[n] then
            error({ code = "invalid_argument", message = "give the number /rules shows next to an added rule (1 to " .. #list .. ")" })
        end
        h7.memory.delete("project", key_of(list[n].id), { session = session })
        ctx.notice("rule " .. n .. " removed")
    elseif sub == "send" then
        local text = render(gather(session), HEADER)
        if not text then
            ctx.notice("no rules for this project")
            return
        end
        ctx.attach(text)
        ctx.memory.set("session", GIVEN_KEY, hash(render(gather(session), "") or ""))
        ctx.notice("the rules go with your next message")
    else
        error({ code = "invalid_argument", message = USAGE })
    end
end)
