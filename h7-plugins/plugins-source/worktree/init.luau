-- worktree: one git worktree (and branch) per session, so several agents can work on the same
-- repository without trampling each other. /wt new, list, switch, merge, rm, clean.

local wt = require("lib/init")

local ACTIONS = { "new", "list", "ls", "switch", "merge", "rm", "clean" }
local USAGE = "usage: /wt new <name> [--from <base>] [--backend <name>] [<task>] | /wt list | "
    .. "/wt switch [<name>] | /wt merge <name> [--rebase] | /wt rm <name> [--force] | /wt clean"

h7.setting("location", {
    type = "string",
    default = wt.DEFAULT_LOCATION,
    description = "Folder of the worktrees, relative to the main repository",
})
h7.setting("switch", {
    type = "boolean",
    default = true,
    description = "Show a new worktree's session in the window that made it",
})
h7.setting("backend", {
    type = "string",
    default = "",
    description = "Backend of new worktree sessions (\"\" = the backend of the session you type in)",
})

local function invalid(message: string): never
    wt.fail(message, "invalid_argument")
end

local function repo_of(ctx)
    return wt.repo(ctx.cwd, h7.settings.get("location"))
end

-- The first word of `text` and what follows it.
local function word(text: string): (string?, string)
    local w, rest = string.match(text, "^%s*(%S+)%s*(.*)$")
    return w, rest or ""
end

-- Live sessions of worktree `name` in `repo`, newest first.
local function sessions_of(repo, name: string)
    local out = {}
    for _, info in h7.sessions.list() do
        local labels = info.labels or {}
        if labels.worktree == name and labels["worktree-repo"] == repo.id and info.state ~= "exited" then
            table.insert(out, info)
        end
    end
    table.sort(out, function(a, b)
        return a.created_at_ms > b.created_at_ms
    end)
    return out
end

local function backend_for(ctx, wanted: string?): string
    if wanted and wanted ~= "" then
        return wanted
    end
    local setting = h7.settings.get("backend")
    if type(setting) == "string" and setting ~= "" then
        return setting
    end
    if ctx.backend and ctx.backend.name then
        return ctx.backend.name
    end
    if ctx.session then
        return h7.sessions.get(ctx.session).backend
    end
    invalid("no backend to start the session with; pass --backend <name>")
end

-- A session in the worktree, in the backend's default (asking) mode.
local function start_session(repo, item, backend: string, prompt: string?)
    return h7.sessions.create({
        backend = backend,
        cwd = item.path,
        prompt = if prompt and prompt ~= "" then prompt else nil,
        labels = { worktree = item.name, ["worktree-repo"] = repo.id },
    })
end

local function show(ctx, session: string)
    if h7.settings.get("switch") and ctx.client then
        pcall(ctx.switch_session, session)
    end
end

-- Runs `fn` as a task so that slow git work never holds the window; its error becomes a notice.
local function background(ctx, what: string, fn: () -> ())
    h7.task.spawn(function()
        local ok, e = pcall(fn)
        if not ok then
            local message = if type(e) == "table" then e.message else tostring(e)
            ctx.notice(what .. " failed: " .. tostring(message), "error")
        end
    end, { timeout = 15 * 60000 })
end

----------------------------------------------------------------------------------------------
-- Actions

local function new(rest: string, ctx)
    local name, tail = word(rest)
    if name == nil then
        invalid("usage: /wt new <name> [--from <base>] [--backend <name>] [<task>]")
    end
    wt.check_name(name)
    local base, backend
    while true do
        local flag, after = word(tail)
        if flag == "--from" then
            base, tail = word(after)
            if base == nil then
                invalid("--from needs a branch or commit")
            end
        elseif flag == "--backend" then
            backend, tail = word(after)
            if backend == nil then
                invalid("--backend needs a backend name")
            end
        elseif flag ~= nil and string.match(flag, "^%-%-") then
            invalid("unknown option " .. flag .. "; " .. USAGE)
        else
            break
        end
    end
    local repo = repo_of(ctx)
    local chosen = backend_for(ctx, backend)
    base = wt.prepare(repo, name, { base = base })
    background(ctx, "/wt new " .. name, function()
        local item = wt.create(repo, name, { base = base })
        local session = start_session(repo, item, chosen, tail)
        ctx.notice(string.format("worktree %s on branch %s from %s; session %s", name, item.branch, tostring(item.base), session))
        show(ctx, session)
    end)
end

local function describe(item, sessions): string
    local parts = { item.name }
    table.insert(parts, if item.branch then "⎇ " .. item.branch else "detached")
    if item.missing then
        table.insert(parts, "folder missing")
    else
        table.insert(parts, if item.dirty then "dirty" else "clean")
    end
    if item.ahead ~= nil then
        table.insert(parts, string.format("↑%d ↓%d %s", item.ahead, item.behind, tostring(item.base)))
    end
    local s = sessions[1]
    table.insert(parts, if s then "session " .. s.id .. " " .. s.state else "no session")
    return table.concat(parts, " · ")
end

local function list(_rest: string, ctx)
    local repo = repo_of(ctx)
    local items = wt.list(repo, true)
    if #items == 0 then
        ctx.notice("no worktrees in " .. repo.location .. "; make one with /wt new <name>")
        return
    end
    local rows, lines = {}, {}
    for _, item in items do
        local sessions = sessions_of(repo, item.name)
        local s = sessions[1]
        table.insert(lines, describe(item, sessions))
        table.insert(rows, {
            id = item.name,
            cells = {
                item.name,
                item.branch or "detached",
                if item.missing then { text = "missing", style = "error" }
                    elseif item.dirty then { text = "dirty", style = "warn" }
                    else { text = "clean", style = "ok" },
                if item.ahead ~= nil then string.format("↑%d ↓%d", item.ahead, item.behind) else "?",
                if s then s.state else { text = "none", style = "dim" },
            },
        })
    end
    ctx.notice(table.concat(lines, "\n"))
    if ctx.client then
        pcall(ctx.overlay, {
            id = "worktrees",
            title = "Worktrees · Enter switches",
            widget = {
                type = "table",
                columns = {
                    { title = "Name", width = 20 },
                    { title = "Branch", width = 20 },
                    { title = "Files", width = 8 },
                    { title = "vs base", width = 10 },
                    { title = "Session" },
                },
                rows = rows,
            },
            on_submit = function(row, cx)
                local name = if type(row) == "table" then row.id else row
                local found = sessions_of(repo, name)[1]
                if found then
                    cx.switch_session(found.id)
                else
                    cx.notice("no session in " .. tostring(name) .. "; /wt switch " .. tostring(name) .. " starts one")
                end
            end,
        })
    end
end

local function switch_to(repo, name: string, ctx)
    local item = wt.get(repo, name)
    local found = sessions_of(repo, name)[1]
    if found then
        if not ctx.client then
            ctx.notice("session " .. found.id .. " works in " .. name)
            return
        end
        ctx.switch_session(found.id)
        return
    end
    local backend = backend_for(ctx, nil)
    background(ctx, "/wt switch " .. name, function()
        local session = start_session(repo, item, backend, nil)
        ctx.notice("started session " .. session .. " in " .. name)
        if ctx.client then
            pcall(ctx.switch_session, session)
        end
    end)
end

local function switch(rest: string, ctx)
    local name = word(rest)
    if name then
        wt.check_name(name)
        switch_to(repo_of(ctx), name, ctx)
        return
    end
    local repo = repo_of(ctx)
    local items = wt.list(repo)
    if #items == 0 then
        invalid("no worktrees in " .. repo.location .. "; make one with /wt new <name>")
    end
    if not ctx.client then
        invalid("usage: /wt switch <name>")
    end
    local choices = {}
    for _, item in items do
        local s = sessions_of(repo, item.name)[1]
        table.insert(choices, {
            label = item.name,
            hint = if s then "session " .. s.id .. " " .. s.state else "starts a session",
            value = item.name,
        })
    end
    h7.ui.pick({
        client = ctx.client,
        title = "Switch to a worktree",
        items = choices,
        on_pick = function(name, cx)
            switch_to(repo, name, cx)
        end,
    })
end

local function merge(rest: string, ctx)
    local name, tail = word(rest)
    if name == nil then
        invalid("usage: /wt merge <name> [--rebase]")
    end
    wt.check_name(name)
    local flag = word(tail)
    if flag ~= nil and flag ~= "--rebase" then
        invalid("unknown option " .. flag .. "; usage: /wt merge <name> [--rebase]")
    end
    local repo = repo_of(ctx)
    wt.get(repo, name)
    background(ctx, "/wt merge " .. name, function()
        ctx.notice(wt.merge(repo, name, { rebase = flag == "--rebase" }))
    end)
end

local function close_sessions(repo, name: string): number
    local closed = 0
    for _, s in sessions_of(repo, name) do
        if pcall(h7.sessions.close, s.id) then
            closed += 1
        end
    end
    return closed
end

local function rm(rest: string, ctx)
    local name, tail = word(rest)
    if name == nil then
        invalid("usage: /wt rm <name> [--force]")
    end
    wt.check_name(name)
    local flag = word(tail)
    if flag ~= nil and flag ~= "--force" then
        invalid("unknown option " .. flag .. "; usage: /wt rm <name> [--force]")
    end
    local force = flag == "--force"
    local repo = repo_of(ctx)
    local item = wt.get(repo, name, true)
    local why = wt.unsafe(item)
    if why and not force then
        invalid(name .. " was not removed: " .. why .. ". /wt rm " .. name .. " --force discards it")
    end
    for _, s in sessions_of(repo, name) do
        if s.id == ctx.session then
            invalid("this session works in " .. name .. "; run /wt rm from another session")
        end
    end
    background(ctx, "/wt rm " .. name, function()
        local closed = close_sessions(repo, name)
        local summary = wt.remove(repo, name, { force = force })
        if closed > 0 then
            summary ..= string.format(" and closed %d session%s", closed, if closed == 1 then "" else "s")
        end
        ctx.notice(summary)
    end)
end

local function clean(_rest: string, ctx)
    local repo = repo_of(ctx)
    local items = wt.list(repo, true)
    background(ctx, "/wt clean", function()
        local removed, kept = {}, {}
        for _, item in items do
            local why = wt.unsafe(item)
            local sessions = sessions_of(repo, item.name)
            for _, s in sessions do
                if s.state == "running" then
                    why = why or "its session " .. s.id .. " is working"
                end
                if s.id == ctx.session then
                    why = why or "this session works in it"
                end
            end
            if why then
                table.insert(kept, item.name .. " (" .. why .. ")")
            else
                close_sessions(repo, item.name)
                local ok, e = pcall(wt.remove, repo, item.name, {})
                if ok then
                    table.insert(removed, item.name)
                else
                    table.insert(kept, item.name .. " (" .. tostring(if type(e) == "table" then e.message else e) .. ")")
                end
            end
        end
        local lines = {}
        table.insert(lines, if #removed > 0 then "removed " .. table.concat(removed, ", ") else "removed nothing")
        if #kept > 0 then
            table.insert(lines, "kept " .. table.concat(kept, "; "))
        end
        ctx.notice(table.concat(lines, "\n"))
    end)
end

local HANDLERS = { new = new, list = list, ls = list, switch = switch, merge = merge, rm = rm, clean = clean }

local function names_for(prefix: string, ctx): { string }
    local ok, repo = pcall(repo_of, ctx)
    if not ok then
        return {}
    end
    local ok2, items = pcall(wt.list, repo)
    if not ok2 then
        return {}
    end
    local out = {}
    for _, item in items do
        if string.sub(item.name, 1, #prefix) == prefix then
            table.insert(out, item.name)
        end
    end
    return out
end

h7.command({
    name = "wt",
    description = "Git worktrees, one per session: new, list, switch, merge, rm, clean",
    args = {
        { name = "action", type = "enum", values = ACTIONS, optional = true, description = "what to do" },
        {
            name = "rest",
            type = "rest",
            optional = true,
            description = "the worktree name and options",
            complete = names_for,
        },
    },
}, function(args, ctx)
    local action = if type(args) == "table" then args.action else word(tostring(args or ""))
    local rest = if type(args) == "table" then args.rest or "" else ""
    if action == nil then
        list("", ctx)
        return
    end
    local handler = HANDLERS[action]
    if handler == nil then
        invalid(USAGE)
    end
    handler(rest, ctx)
end)

-- A worktree session's status segment: its worktree's name.
h7.status(function(ctx)
    local ok, info = pcall(h7.sessions.get, ctx.session)
    local name = ok and info.labels and info.labels.worktree
    return if name then "⑂ " .. name else nil
end)
