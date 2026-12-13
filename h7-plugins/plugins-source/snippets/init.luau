-- snippets: prompt templates with variables. `/s <name> [input]` expands one and sends it to the
-- agent. Snippets come from Markdown files (the project's, then yours) and from /s new.

local SAVED = "snippets/"          -- global memory: snippets saved with /s new
local MAX_SNIPPET = 16 * 1024      -- bytes of one template
local MAX_MESSAGE = 64 * 1024      -- bytes of one expanded message
local DIFF_BYTES = 24 * 1024
local FILE_BYTES = 32 * 1024
local SUBCOMMANDS = { "new", "rm", "ls", "show" }

type Snippet = { name: string, text: string, description: string?, source: string, path: string? }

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

-- False when missing or outside the read grant.
local function exists(path: string): boolean
    local ok, found = pcall(h7.fs.exists, path)
    return ok and found == true
end

-- The project root: the nearest folder holding .git, else the folder itself.
local function project_of(cwd: string?): string?
    if not cwd then
        return nil
    end
    local dir: string? = cwd
    while dir do
        if exists(join(dir, ".git")) then
            return dir
        end
        dir = parent(dir)
    end
    return cwd
end

local function is_name(name: string): boolean
    return string.match(name, "^[a-z0-9][a-z0-9_%-]*$") ~= nil and #name <= 32
end

----------------------------------------------------------------------------------------------
-- Loading

-- Splits an optional front matter (`---` / `description: …` / `---`) from a template.
local function parse_file(text: string): (string, string?)
    text = string.gsub(text, "\r\n", "\n")
    local head, body = string.match(text, "^%-%-%-\n(.-)\n%-%-%-\n?(.*)$")
    if head then
        local description = string.match(head, "description:%s*([^\n]+)")
        return body, description
    end
    return text, nil
end

local function from_dir(dir: string, source: string, into: { [string]: Snippet })
    if not exists(dir) then
        return
    end
    local ok, entries = pcall(h7.fs.list, dir)
    if not ok then
        return
    end
    for _, entry in entries do
        local name = string.match(entry.name, "^(.+)%.md$")
        if entry.kind == "file" and name and is_name(name) and not into[name] then
            local path = join(dir, entry.name)
            local read_ok, text = pcall(h7.fs.read, path)
            if read_ok and #text <= MAX_SNIPPET then
                local body, description = parse_file(text)
                into[name] = { name = name, text = body, description = description, source = source, path = path }
            end
        end
    end
end

-- Every snippet, by name; earlier sources win: the project's files, yours, then saved ones.
local function all(cwd: string?): { [string]: Snippet }
    local out = {}
    local project = project_of(cwd)
    if project then
        from_dir(join(join(project, ".h7"), "snippets"), "project", out)
    end
    from_dir(join(join(h7.home, "profile"), "snippets"), "profile", out)
    from_dir(join(h7.home, "snippets"), "home", out)
    for _, key in h7.memory.list("global", SAVED) do
        local name = string.sub(key, #SAVED + 1)
        local value = h7.memory.get("global", key)
        if not out[name] and type(value) == "table" and type(value.text) == "string" then
            out[name] = { name = name, text = value.text, description = value.description, source = "saved" }
        end
    end
    return out
end

local function sorted(map: { [string]: Snippet }): { Snippet }
    local list = {}
    for _, s in map do
        table.insert(list, s)
    end
    table.sort(list, function(a, b)
        return a.name < b.name
    end)
    return list
end

local function first_line(text: string): string
    local line = string.match(text, "^%s*([^\n]*)") or ""
    if #line > 60 then
        line = string.sub(line, 1, 57) .. "..."
    end
    return line
end

----------------------------------------------------------------------------------------------
-- Expansion

local function cut(text: string, bytes: number, what: string): string
    if #text <= bytes then
        return text
    end
    return string.sub(text, 1, bytes) .. "\n[… " .. what .. " cut at " .. math.floor(bytes / 1024) .. " KiB]"
end

local function git(cwd: string?, args: { string }): string?
    local ok, r = pcall(h7.exec, "git", args, { cwd = cwd, timeout = 5000 })
    if not ok or r.code ~= 0 then
        return nil
    end
    return r.stdout
end

local function uses_input(text: string): boolean
    return string.find(text, "{{%s*input%s*}}") ~= nil
end

-- Expands the template's variables; raises with a message the user sees when one cannot be.
local function expand(snippet: Snippet, input: string, cwd: string?): string
    local failure = nil
    local text = string.gsub(snippet.text, "{{%s*([%w_]+)%s*:?%s*([^}]-)%s*}}", function(var: string, arg: string)
        if failure then
            return ""
        end
        if var == "input" then
            return input
        elseif var == "branch" then
            local out = git(cwd, { "rev-parse", "--abbrev-ref", "HEAD" })
            return if out then (string.gsub(out, "%s+$", "")) else "(not a git repository)"
        elseif var == "diff" then
            local out = git(cwd, { "diff", "HEAD", "--no-color", "--no-ext-diff" })
                or git(cwd, { "diff", "--no-color", "--no-ext-diff" })
            if not out then
                return "(not a git repository)"
            end
            out = string.gsub(out, "%s+$", "")
            return if out == "" then "(no changes)" else cut(out, DIFF_BYTES, "diff")
        elseif var == "file" then
            if arg == "" then
                failure = "{{file:path}} needs a path"
                return ""
            end
            local path = if string.match(arg, "^[/\\]") or string.match(arg, "^%a:[/\\]") then arg
                elseif cwd then join(cwd, arg)
                else arg
            local ok, content = pcall(h7.fs.read, path)
            if not ok then
                failure = "cannot read " .. arg .. " (only files of the project can be read)"
                return ""
            end
            return cut(content, FILE_BYTES, arg)
        elseif var == "selection" then
            failure = "{{selection}} needs the clipboard API (h7.os), which this H7 doesn't have yet"
            return ""
        end
        return nil -- not a variable: left as written
    end)
    if failure then
        error({ code = "invalid_argument", message = snippet.name .. ": " .. failure })
    end
    text = string.gsub(text, "%s+$", "")
    if text == "" then
        error({ code = "invalid_argument", message = snippet.name .. " expands to nothing" })
    end
    if #text > MAX_MESSAGE then
        error({ code = "too_large", message = snippet.name .. " expands to " .. #text .. " bytes; at most " .. MAX_MESSAGE })
    end
    return text
end

----------------------------------------------------------------------------------------------
-- Commands

local function trim(s: string): string
    return (string.gsub(string.gsub(s, "^%s+", ""), "%s+$", ""))
end

local function send(ctx, snippet: Snippet, input: string)
    ctx.send(expand(snippet, input, ctx.cwd))
end

local function pick(ctx)
    local list = sorted(all(ctx.cwd))
    if #list == 0 then
        ctx.notice("no snippets yet: /s new <name> <text>, or put <name>.md files in " .. join(h7.home, "snippets"))
        return
    end
    local items = {}
    for _, s in list do
        table.insert(items, { label = s.name, hint = s.description or first_line(s.text), value = s.name })
    end
    h7.ui.pick({
        id = "snippet",
        client = ctx.client,
        session = ctx.session,
        title = "Snippets",
        placeholder = "type to filter",
        items = items,
        on_pick = function(name, pctx)
            local snippet = all(pctx.cwd or ctx.cwd)[name]
            if not snippet then
                return
            end
            if not uses_input(snippet.text) then
                send(pctx, snippet, "")
                return
            end
            h7.ui.prompt({
                id = "snippet-input",
                client = pctx.client,
                session = pctx.session,
                title = name .. ": input",
                placeholder = "what goes in {{input}}",
                on_submit = function(text, qctx)
                    send(qctx, snippet, text)
                end,
            })
        end,
    })
end

local function list_text(cwd: string?): string
    local list = sorted(all(cwd))
    if #list == 0 then
        return "no snippets yet: /s new <name> <text>"
    end
    local lines = {}
    for _, s in list do
        table.insert(lines, s.name .. "  (" .. s.source .. ")  " .. (s.description or first_line(s.text)))
    end
    return table.concat(lines, "\n")
end

local function subcommand(sub: string, rest: string, ctx)
    if sub == "ls" then
        ctx.notice(list_text(ctx.cwd))
    elseif sub == "show" then
        local s = all(ctx.cwd)[trim(rest)]
        if not s then
            error({ code = "not_found", message = "no snippet " .. trim(rest) })
        end
        ctx.notice(s.name .. " (" .. s.source .. (if s.path then ", " .. s.path else "") .. "):\n" .. s.text)
    elseif sub == "new" then
        local name, text = string.match(trim(rest), "^(%S+)%s+(.+)$")
        if not name then
            error({ code = "invalid_argument", message = "usage: /s new <name> <text>" })
        end
        if not is_name(name) or table.find(SUBCOMMANDS, name) then
            error({ code = "invalid_argument", message = "a snippet name is a-z, 0-9, _ and -, at most 32, and not new, rm, ls or show" })
        end
        if #text > MAX_SNIPPET then
            error({ code = "too_large", message = "a snippet is at most " .. MAX_SNIPPET .. " bytes" })
        end
        local existing = all(ctx.cwd)[name]
        if existing and existing.source ~= "saved" then
            error({ code = "invalid_argument", message = name .. " is a file (" .. tostring(existing.path) .. "); edit it there" })
        end
        h7.memory.set("global", SAVED .. name, { text = text })
        ctx.notice((if existing then "replaced " else "saved ") .. name .. (if uses_input(text) then " (takes input: /s " .. name .. " <input>)" else ""))
    elseif sub == "rm" then
        local name = trim(rest)
        local existing = all(ctx.cwd)[name]
        if not existing then
            error({ code = "not_found", message = "no snippet " .. name })
        end
        if existing.source ~= "saved" then
            error({ code = "invalid_argument", message = name .. " is a file (" .. tostring(existing.path) .. "); delete it there" })
        end
        h7.memory.delete("global", SAVED .. name)
        ctx.notice("removed " .. name)
    end
end

h7.command("s", {
    description = "Send a prompt snippet: /s <name> [input]; /s new, rm, ls, show",
    args = {
        {
            name = "name",
            type = "string",
            optional = true,
            description = "the snippet, or new, rm, ls, show",
            complete = function(prefix, ctx)
                local out = {}
                for _, s in sorted(all(ctx.cwd)) do
                    if string.sub(s.name, 1, #prefix) == prefix then
                        table.insert(out, s.name)
                    end
                end
                for _, sub in SUBCOMMANDS do
                    if string.sub(sub, 1, #prefix) == prefix then
                        table.insert(out, sub)
                    end
                end
                return out
            end,
        },
        { name = "input", type = "rest", optional = true, description = "what goes in {{input}}" },
    },
}, function(args, ctx)
    local name = if type(args) == "table" and type(args.name) == "string" then args.name else ""
    local input = if type(args) == "table" and type(args.input) == "string" then args.input else ""
    if name == "" then
        if ctx.client then
            pick(ctx)
        else
            ctx.notice(list_text(ctx.cwd))
        end
        return
    end
    if table.find(SUBCOMMANDS, name) then
        subcommand(name, input, ctx)
        return
    end
    local snippet = all(ctx.cwd)[name]
    if not snippet then
        error({ code = "not_found", message = "no snippet " .. name .. "; /s ls lists them" })
    end
    if uses_input(snippet.text) and trim(input) == "" then
        error({ code = "invalid_argument", message = name .. " takes input: /s " .. name .. " <input>" })
    end
    send(ctx, snippet, input)
end)

-- @snippet mentions, once this H7 has input hooks (M10 T14): a snippet mentioned in a message becomes the
-- expanded snippet. Registered only when the API exists, so the plugin loads on older servers.
if type((h7 :: any).mention) == "function" then
    pcall((h7 :: any).mention, "snippet", {
        description = "a prompt snippet",
        complete = function(query, ctx)
            local out = {}
            for _, s in sorted(all(ctx.cwd)) do
                if string.sub(s.name, 1, #query) == query then
                    table.insert(out, { value = s.name, label = s.name, detail = s.description or first_line(s.text) })
                end
            end
            return out
        end,
        expand = function(value, ctx)
            local s = all(ctx.cwd)[value]
            if not s then
                return nil
            end
            return expand(s, "", ctx.cwd)
        end,
    })
end
