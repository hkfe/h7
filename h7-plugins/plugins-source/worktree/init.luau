-- worktree: one branch and one folder per session, so several agents can work on the same
-- repository without trampling each other.
--
-- Every name is checked before it reaches a path or a git argument, git gets its arguments as
-- separate words with `--` before user values, and merge and rm only touch worktrees this plugin
-- made (kept in global memory, per repository).

local NAME_PATTERN = "^[a-z0-9][a-z0-9._-]*$"
local MAX_NAME = 48
local ASKING_DEFAULT = { codex = "read-only" }
local SUBCOMMANDS = { "new", "ls", "merge", "rm" }

h7.setting("location", {
    type = "string",
    default = "../{repo}.worktrees",
    description = "Folder for new worktrees, relative to the repository root ({repo} is its folder name)",
})

----------------------------------------------------------------------------------------------
-- git and paths

local function git(cwd: string, args: { string }, timeout: number?)
    local full = { "--no-optional-locks", "-c", "core.quotepath=off", "-c", "color.ui=never" }
    for _, a in args do
        table.insert(full, a)
    end
    return h7.exec("git", full, { cwd = cwd, timeout = timeout or 30000 })
end

local function trim(text: string): string
    return string.match(text, "^%s*(.-)%s*$") or ""
end

local function must(r, what: string): string
    if r.code ~= 0 then
        local why = trim(r.stderr)
        if why == "" then
            why = trim(r.stdout)
        end
        error({ code = "invalid_argument", message = what .. ": " .. (if why ~= "" then why else "exit " .. tostring(r.code)) })
    end
    return trim(r.stdout)
end

-- Forward slashes, no `.` or `..` components, no trailing slash; a drive letter or a leading
-- slash is kept.
local function normalize(path: string): string
    path = string.gsub(path, "\\", "/")
    local prefix, rest = string.match(path, "^(%a:/)(.*)$")
    if not prefix then
        prefix, rest = string.match(path, "^(/)(.*)$")
    end
    if not prefix then
        prefix, rest = "", path
    end
    local parts = {}
    for part in string.gmatch(rest, "[^/]+") do
        if part == ".." then
            if #parts > 0 and parts[#parts] ~= ".." then
                table.remove(parts)
            elseif prefix == "" then
                table.insert(parts, part)
            end
        elseif part ~= "." then
            table.insert(parts, part)
        end
    end
    return prefix .. table.concat(parts, "/")
end

local function inside(path: string, folder: string): boolean
    local p, f = string.lower(normalize(path)), string.lower(normalize(folder))
    return string.sub(p, 1, #f + 1) == f .. "/" and #p > #f + 1
end

-- { root, common } of the repository holding `cwd`: the main worktree's folder and its git
-- folder, the same from inside any linked worktree.
local known = {} -- cwd -> repository, for completion (which has 100 ms)

local function repository(cwd: string)
    local out = must(git(cwd, { "rev-parse", "--path-format=absolute", "--git-common-dir" }), "not in a git repository")
    local common = normalize(out)
    local root = string.match(common, "^(.*)/%.git$")
    if not root then
        error({ code = "invalid_argument", message = "a bare repository has no main worktree: " .. common })
    end
    local repo = { root = root, common = common }
    known[cwd] = repo
    return repo
end

local function check_name(name: string)
    if #name == 0 or #name > MAX_NAME or not string.match(name, NAME_PATTERN)
        or string.find(name, "..", 1, true) or string.match(name, "%.lock$") or string.match(name, "%.$") then
        error({
            code = "invalid_argument",
            message = string.format("%q is not a worktree name: use 1 to %d of a-z, 0-9, '.', '_', '-', starting with a letter or digit", name, MAX_NAME),
        })
    end
end

local function folder_for(repo): string
    local location = h7.settings.get("location")
    if type(location) ~= "string" or trim(location) == "" then
        location = "../{repo}.worktrees"
    end
    local name = string.match(repo.root, "([^/]+)$") or "repo"
    location = string.gsub(location, "{repo}", (string.gsub(name, "%%", "%%%%")))
    if string.match(location, "^%a:[/\\]") or string.match(location, "^[/\\]") then
        return normalize(location)
    end
    return normalize(repo.root .. "/" .. location)
end

----------------------------------------------------------------------------------------------
-- The plugin's own list, per repository

-- FNV-1a: a short, stable key for a repository whatever the length of its path.
local function hash(text: string): string
    local h = 2166136261
    for i = 1, #text do
        h = bit32.bxor(h, string.byte(text, i))
        -- h * 16777619 mod 2^32, kept below 2^53 so no digit is lost: 16777619 = 2^24 + 403.
        h = (bit32.lshift(h, 24) + h * 403) % 4294967296
    end
    return string.format("%08x", h)
end

local function list_key(repo): string
    local name = string.sub(string.match(repo.root, "([^/]+)$") or "repo", 1, 64)
    return "worktree/" .. hash(string.lower(repo.common)) .. "/" .. name
end

local function load(repo)
    local value = h7.memory.get("global", list_key(repo))
    return if type(value) == "table" then value else {}
end

local function change(repo, fn)
    h7.memory.update("global", list_key(repo), function(old)
        local list = if type(old) == "table" then old else {}
        fn(list)
        return list
    end)
end

local function record(repo, name: string)
    local entry = load(repo)[name]
    if type(entry) ~= "table" then
        error({ code = "not_found", message = name .. " is not a worktree this plugin made; /wt ls lists them" })
    end
    return entry
end

----------------------------------------------------------------------------------------------
-- Sessions

local function create_session(backend: string, cwd: string, mode: string?, labels)
    local function try(m: string?)
        return pcall(h7.sessions.create, { backend = backend, cwd = cwd, permission_mode = m, labels = labels })
    end
    if mode then
        local ok, id = try(mode)
        if ok then
            return id, nil
        end
    end
    local fallback = ASKING_DEFAULT[backend]
    local ok, id = try(fallback)
    if not ok then
        error(id)
    end
    local note = nil
    if mode and mode ~= fallback then
        note = string.format("the session runs in %s, not %s: a plugin starts sessions only in a mode that asks, unless [plugins.worktree] allow_modes grants more",
            fallback or "the backend's default mode", mode)
    end
    return id, note
end

local function alive(id: string?): boolean
    if type(id) ~= "string" then
        return false
    end
    local ok, info = pcall(h7.sessions.get, id)
    return ok and info.state ~= "exited"
end

----------------------------------------------------------------------------------------------
-- Subcommands

local function parse_flags(text: string, known)
    local flags, words = {}, {}
    local list = string.split(trim(text), " ")
    local i = 1
    while i <= #list do
        local word = list[i]
        if word ~= "" then
            local takes = known[word]
            if takes == true then
                flags[word] = true
            elseif takes == "value" then
                i += 1
                flags[word] = list[i]
                if not flags[word] or flags[word] == "" then
                    error({ code = "invalid_argument", message = word .. " needs a value" })
                end
            elseif string.sub(word, 1, 1) == "-" then
                error({ code = "invalid_argument", message = "unknown option " .. word })
            else
                table.insert(words, word)
            end
        end
        i += 1
    end
    return flags, words
end

local function new(ctx, rest: string)
    local flags, words = parse_flags(rest, { ["--from"] = "value", ["--backend"] = "value" })
    local name = words[1]
    if not name or #words > 1 then
        error({ code = "invalid_argument", message = "usage: /wt new <name> [--from <base>] [--backend <name>]" })
    end
    check_name(name)
    local repo = repository(ctx.cwd)
    must(git(repo.root, { "check-ref-format", "--branch", name }), name .. " is not a valid branch name")
    if load(repo)[name] then
        error({ code = "invalid_argument", message = "worktree " .. name .. " exists; /wt ls lists them" })
    end
    local folder = folder_for(repo)
    local path = normalize(folder .. "/" .. name)
    if not inside(path, folder) then
        error({ code = "invalid_argument", message = "the worktree would land outside " .. folder })
    end
    local base_branch = nil
    local base = flags["--from"]
    if base then
        must(git(repo.root, { "rev-parse", "--verify", "--quiet", "--end-of-options", base .. "^{commit}" }), base .. " is not a commit")
        local short = git(repo.root, { "rev-parse", "--verify", "--quiet", "--end-of-options", "refs/heads/" .. base })
        base_branch = if short.code == 0 then base else nil
    else
        local head = git(repo.root, { "symbolic-ref", "--quiet", "--short", "HEAD" })
        base_branch = if head.code == 0 then trim(head.stdout) else nil
    end
    local exists = git(repo.root, { "rev-parse", "--verify", "--quiet", "--end-of-options", "refs/heads/" .. name }).code == 0
    local args = { "worktree", "add" }
    if exists then
        if base then
            error({ code = "invalid_argument", message = "branch " .. name .. " exists; leave out --from to check it out" })
        end
        table.insert(args, "--")
        table.insert(args, path)
        table.insert(args, name)
    else
        table.insert(args, "-b")
        table.insert(args, name)
        table.insert(args, "--")
        table.insert(args, path)
        if base then
            table.insert(args, base)
        end
    end
    must(git(repo.root, args, 120000), "git worktree add")
    local me = h7.sessions.get(ctx.session)
    local backend = flags["--backend"] or me.backend
    local ok, session, warning = pcall(create_session, backend, path, me.mode, { role = name, worktree = name })
    if not ok then
        -- The worktree stays; /wt rm removes it.
        local e = session
        session = nil
        warning = "no session started: " .. (if type(e) == "table" then tostring(e.message) else tostring(e))
    end
    change(repo, function(list)
        list[name] = { path = path, base = base_branch, session = session, backend = backend, created = h7.now() }
    end)
    if session then
        pcall(ctx.switch_session, session)
    end
    ctx.notice(string.format("worktree %s at %s (branch %s%s%s)", name, path, name,
        if base_branch then " from " .. base_branch else "",
        if session then ", session " .. session else ""))
    if warning then
        ctx.notice(warning, "warn")
    end
end

-- Changed files in a worktree; -1 when it is gone or broken.
local function dirty(path: string): number
    local ok, r = pcall(git, path, { "status", "--porcelain" })
    if not ok or r.code ~= 0 then
        return -1
    end
    local n = 0
    for _ in string.gmatch(r.stdout, "[^\n]+") do
        n += 1
    end
    return n
end

local function ls(ctx)
    local repo = repository(ctx.cwd)
    local list = load(repo)
    local names = {}
    for name in list do
        table.insert(names, name)
    end
    table.sort(names)
    if #names == 0 then
        ctx.notice("no worktrees yet; /wt new <name> makes one")
        return
    end
    local rows, plain = {}, {}
    for _, name in names do
        local entry = list[name]
        local changes = dirty(entry.path)
        local ahead = "?"
        if entry.base then
            local r = git(repo.root, { "rev-list", "--count", entry.base .. ".." .. name, "--" })
            if r.code == 0 then
                ahead = trim(r.stdout)
            end
        end
        local state = "closed"
        if alive(entry.session) then
            state = h7.sessions.get(entry.session).state
        end
        local changed = if changes < 0 then "missing" elseif changes == 0 then "clean" else changes .. " changed"
        table.insert(rows, {
            id = name,
            cells = {
                name,
                { text = state, style = if state == "closed" then "dim" else "text" },
                { text = changed, style = if changes == 0 then "ok" else "warn" },
                ahead .. " ahead of " .. (entry.base or "?"),
            },
        })
        table.insert(plain, string.format("%s  %s  %s  %s ahead of %s", name, state, changed, ahead, entry.base or "?"))
    end
    local shown = pcall(ctx.overlay, {
        id = "worktrees",
        title = string.format("%d worktrees · Enter: go to its session", #rows),
        widget = {
            type = "table",
            columns = { { title = "Worktree", width = 24 }, { title = "Session", width = 9 }, { title = "Files", width = 12 }, { title = "Branch" } },
            rows = rows,
        },
        on_submit = function(name, octx)
            local entry = load(repo)[name]
            if entry and alive(entry.session) then
                octx.switch_session(entry.session)
            else
                octx.notify("the session of " .. tostring(name) .. " is closed")
            end
        end,
    })
    if not shown then
        ctx.notice(table.concat(plain, "\n"))
    end
end

local function merge(ctx, rest: string)
    local flags, words = parse_flags(rest, { ["--rebase"] = true })
    local name = words[1]
    if not name or #words > 1 then
        error({ code = "invalid_argument", message = "usage: /wt merge <name> [--rebase]" })
    end
    check_name(name)
    local repo = repository(ctx.cwd)
    local entry = record(repo, name)
    if not entry.base then
        error({ code = "invalid_argument", message = name .. " was not made from a branch; merge it by hand" })
    end
    local changes = dirty(entry.path)
    if changes ~= 0 then
        error({ code = "invalid_argument", message = name .. " has uncommitted changes; commit them first" })
    end
    local head = git(repo.root, { "symbolic-ref", "--quiet", "--short", "HEAD" })
    if head.code ~= 0 or trim(head.stdout) ~= entry.base then
        error({ code = "invalid_argument", message = string.format("check out %s in %s first", entry.base, repo.root) })
    end
    if dirty(repo.root) ~= 0 then
        error({ code = "invalid_argument", message = repo.root .. " has uncommitted changes" })
    end
    ctx.notice("merging " .. name .. " into " .. entry.base .. "…")
    h7.task.spawn(function()
        if flags["--rebase"] then
            local r = git(entry.path, { "rebase", "--end-of-options", entry.base }, 300000)
            if r.code ~= 0 then
                git(entry.path, { "rebase", "--abort" })
                ctx.notice("rebase of " .. name .. " onto " .. entry.base .. " failed and was undone:\n" .. trim(r.stdout .. "\n" .. r.stderr), "warn")
                return
            end
            r = git(repo.root, { "merge", "--ff-only", "--end-of-options", name }, 300000)
            if r.code ~= 0 then
                ctx.notice("fast-forward of " .. entry.base .. " failed:\n" .. trim(r.stderr), "warn")
                return
            end
        else
            local r = git(repo.root, { "merge", "--no-ff", "--no-edit", "--end-of-options", name }, 300000)
            if r.code ~= 0 then
                git(repo.root, { "merge", "--abort" })
                ctx.notice("merge of " .. name .. " into " .. entry.base .. " failed and was undone:\n" .. trim(r.stdout .. "\n" .. r.stderr), "warn")
                return
            end
        end
        local top = git(repo.root, { "log", "-1", "--format=%h %s" })
        ctx.notice(string.format("merged %s into %s: %s", name, entry.base, trim(top.stdout)))
    end)
end

local function rm(ctx, rest: string)
    local flags, words = parse_flags(rest, { ["--force"] = true })
    local name = words[1]
    if not name or #words > 1 then
        error({ code = "invalid_argument", message = "usage: /wt rm <name> [--force]" })
    end
    check_name(name)
    local repo = repository(ctx.cwd)
    local entry = record(repo, name)
    local force = flags["--force"] == true
    if not force then
        if dirty(entry.path) > 0 then
            error({ code = "invalid_argument", message = name .. " has uncommitted changes; /wt rm " .. name .. " --force discards them" })
        end
        local merged = entry.base and git(repo.root, { "merge-base", "--is-ancestor", "--end-of-options", name, entry.base }).code == 0
        if not merged then
            error({ code = "invalid_argument", message = name .. " has commits not in " .. tostring(entry.base) .. "; /wt merge it, or /wt rm " .. name .. " --force deletes them" })
        end
    end
    if alive(entry.session) then
        pcall(h7.sessions.close, entry.session)
    end
    local args = { "worktree", "remove" }
    if force then
        table.insert(args, "--force")
    end
    table.insert(args, "--")
    table.insert(args, entry.path)
    must(git(repo.root, args, 120000), "git worktree remove")
    git(repo.root, { "worktree", "prune" })
    local deleted = git(repo.root, { "branch", if force then "-D" else "-d", "--", name })
    change(repo, function(list) list[name] = nil end)
    ctx.notice(string.format("removed worktree %s%s", name, if deleted.code == 0 then " and its branch" else ""))
end

h7.command("wt", {
    description = "Worktrees: one branch and folder per session (new, ls, merge, rm)",
    args = {
        {
            name = "args",
            type = "rest",
            optional = true,
            description = "new <name> [--from <base>] [--backend <name>] | ls | merge <name> [--rebase] | rm <name> [--force]",
            complete = function(prefix, ctx)
                local sub, rest = string.match(prefix, "^(%S+)%s+(.*)$")
                local out = {}
                if not sub then
                    for _, s in SUBCOMMANDS do
                        if string.sub(s, 1, #prefix) == prefix then
                            table.insert(out, s)
                        end
                    end
                    return out
                end
                if (sub == "merge" or sub == "rm") and type(ctx.cwd) == "string" then
                    local repo = known[ctx.cwd]
                    local ok = repo ~= nil
                    if ok then
                        for name in load(repo) do
                            if string.sub(name, 1, #rest) == rest then
                                table.insert(out, sub .. " " .. name)
                            end
                        end
                    end
                end
                return out
            end,
        },
    },
}, function(args, ctx)
    if type(ctx.cwd) ~= "string" then
        error({ code = "invalid_argument", message = "/wt runs in a session" })
    end
    local sub, rest = string.match(args.args or "", "^%s*(%S*)%s*(.-)%s*$")
    if sub == "new" then
        new(ctx, rest)
    elseif sub == "ls" or sub == "" then
        ls(ctx)
    elseif sub == "merge" then
        merge(ctx, rest)
    elseif sub == "rm" then
        rm(ctx, rest)
    else
        error({ code = "invalid_argument", message = "usage: /wt new | ls | merge | rm" })
    end
end)
