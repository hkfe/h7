-- git: the repository's state in the status line, the diff one command away, and the commit
-- step without leaving the session.

local MAX_SLOTS = 4             -- status bars; the host allows 8 panels in all
local MAX_WATCHED = 3           -- repositories watched (two watches each); the rest are polled
local POLL_MS = 3000            -- refresh interval for a repository that cannot be watched
local DIFF_LINES = 480          -- lines of one file's diff in the overlay
local LINE_BYTES = 400          -- a longer diff line is cut
local TOOL_FILES = 500          -- files git_status returns at most

-- Never reported by the worktree watch, besides the host's defaults (.git, target).
local WATCH_IGNORES = {
    "node_modules", "__pycache__", ".pytest_cache", ".mypy_cache", ".venv", "venv", ".h7",
    "*.swp", "*~", ".#*",
}
-- Inside the git folder only these matter: HEAD, index and refs.
local GITDIR_IGNORES = { "objects", "logs", "hooks", "info", "lfs", "modules", "worktrees", "*.lock" }

h7.setting("status", {
    type = "boolean",
    default = true,
    description = "Show the branch and the counts of changed files in the status line",
})

local repos = {}    -- root -> repository record
local roots = {}    -- session -> root, or false outside a repository
local pending = {}  -- sessions whose repository is being looked for
local bars = {}     -- session -> { id, used }
local watched = 0   -- repositories with live watches

----------------------------------------------------------------------------------------------
-- Running git

local function git(cwd: string, args: { string }, timeout: number?)
    -- No optional locks: a refresh never rewrites the index, so it never wakes its own watch
    -- and never collides with the user's git.
    local full = { "--no-optional-locks", "-c", "core.quotepath=off", "-c", "color.ui=never" }
    for _, a in args do
        table.insert(full, a)
    end
    return h7.exec("git", full, { cwd = cwd, timeout = timeout or 10000 })
end

local function first_line(text: string): string
    return string.match(text, "^%s*([^\r\n]*)") or ""
end

local function failed(what: string, r): string
    local why = first_line(r.stderr)
    if why == "" then
        why = first_line(r.stdout)
    end
    if r.timed_out then
        why = "timed out"
    end
    return what .. ": " .. (if why ~= "" then why else "exit " .. tostring(r.code))
end

-- `git status --porcelain=v2 --branch -z` as a table.
local function parse_status(out: string)
    local s = {
        head = nil, oid = nil, upstream = nil, ahead = 0, behind = 0,
        files = {}, untracked = {}, staged = 0, unstaged = 0, conflicts = 0,
    }
    local records = string.split(out, "\0")
    local i = 1
    while i <= #records do
        local rec = records[i]
        local kind = string.sub(rec, 1, 1)
        if kind == "#" then
            local key, value = string.match(rec, "^# (%S+) (.*)$")
            if key == "branch.head" then
                s.head = if value ~= "(detached)" then value else nil
            elseif key == "branch.oid" then
                s.oid = value
            elseif key == "branch.upstream" then
                s.upstream = value
            elseif key == "branch.ab" then
                local a, b = string.match(value, "^%+(%d+) %-(%d+)$")
                s.ahead, s.behind = tonumber(a) or 0, tonumber(b) or 0
            end
        elseif kind == "1" or kind == "2" or kind == "u" then
            -- Fields before the path: 1 has 8, 2 has 9, u has 10.
            local fields = if kind == "1" then 8 elseif kind == "2" then 9 else 10
            local parts = string.split(rec, " ")
            local xy = parts[2] or ".."
            local path = table.concat(parts, " ", fields + 1)
            local file = { path = path, staged = string.sub(xy, 1, 1), unstaged = string.sub(xy, 2, 2) }
            if kind == "2" then
                i += 1
                file.from = records[i]
            end
            if kind == "u" then
                file.conflict = true
                s.conflicts += 1
            else
                if file.staged ~= "." then
                    s.staged += 1
                end
                if file.unstaged ~= "." then
                    s.unstaged += 1
                end
            end
            table.insert(s.files, file)
        elseif kind == "?" then
            table.insert(s.untracked, string.sub(rec, 3))
        end
        i += 1
    end
    return s
end

----------------------------------------------------------------------------------------------
-- The status line

local function shorten(text: string, max: number): string
    local n = utf8.len(text)
    if n == nil then
        -- Not UTF-8: bytes it is.
        return if #text <= max then text else string.sub(text, 1, max - 1) .. "…"
    end
    if n <= max then
        return text
    end
    -- Cut at a character boundary: the byte where character `max` starts.
    local cut = utf8.offset(text, max) or (#text + 1)
    return string.sub(text, 1, cut - 1) .. "…"
end

-- Segments for the bar ({ text, tone } each); nil outside a repository.
local function segments_of(session: string)
    local root = roots[session]
    local repo = root and repos[root]
    local s = repo and repo.state
    if not s then
        return nil
    end
    local branch = s.head or ("@" .. string.sub(s.oid or "", 1, 7))
    local out = { { text = "⎇ " .. shorten(branch, 20), tone = "accent" } }
    local sync = {}
    if s.ahead > 0 then
        table.insert(sync, "↑" .. s.ahead)
    end
    if s.behind > 0 then
        table.insert(sync, "↓" .. s.behind)
    end
    if #sync > 0 then
        table.insert(out, { text = table.concat(sync, " "), tone = "dim" })
    end
    local counts = {}
    if s.conflicts > 0 then
        table.insert(counts, "✗" .. s.conflicts)
    end
    if s.staged > 0 then
        table.insert(counts, "+" .. s.staged)
    end
    if s.unstaged > 0 then
        table.insert(counts, "●" .. s.unstaged)
    end
    if #s.untracked > 0 then
        table.insert(counts, "?" .. #s.untracked)
    end
    if #counts > 0 then
        table.insert(out, { text = table.concat(counts, " "), tone = if s.conflicts > 0 then "error" else "warn" })
    end
    return out
end

local function status_text(session: string): string?
    local segs = segments_of(session)
    if not segs then
        return nil
    end
    local parts = {}
    for i, seg in segs do
        parts[i] = seg.text
    end
    return table.concat(parts, " ")
end

local function refresh_bar(session: string)
    h7.status_changed()
    local segs = if h7.settings.get("status") then segments_of(session) else nil
    local bar = bars[session]
    if not segs then
        if bar then
            pcall(h7.ui.clear, "statusline", bar.id)
            bars[session] = nil
        end
        return
    end
    if not bar then
        local used, oldest = {}, nil
        for other, b in bars do
            used[b.id] = true
            if oldest == nil or b.used < bars[oldest].used then
                oldest = other
            end
        end
        local id = nil
        for i = 1, MAX_SLOTS do
            if not used["status" .. i] then
                id = "status" .. i
                break
            end
        end
        if id == nil and oldest then
            id = bars[oldest].id
            bars[oldest] = nil
        end
        bar = { id = id :: string, used = 0 }
        bars[session] = bar
    end
    bar.used = h7.now()
    local row = {}
    for i, seg in segs do
        row[i] = { text = " " .. seg.text .. (if i == #segs then " " else ""), tone = seg.tone }
    end
    pcall(h7.ui.statusline, row, { id = bar.id, session = session, priority = 10 })
end

----------------------------------------------------------------------------------------------
-- Repositories: found once per session, refreshed when their files change

local function refresh(repo)
    if repo.busy then
        repo.again = true
        return
    end
    repo.busy = true
    repeat
        repo.again = false
        local ok, r = pcall(git, repo.root, { "status", "--porcelain=v2", "--branch", "-z" }, 5000)
        if ok and r.code == 0 then
            repo.state = parse_status(r.stdout)
        elseif ok then
            h7.log.warn(failed("git status in " .. repo.root, r))
        end
    until not repo.again
    repo.busy = false
    for session in repo.sessions do
        refresh_bar(session)
    end
end

local function gitignore_globs(root: string): { string }
    local globs = {}
    local ok, text = pcall(h7.fs.read, root .. "/.gitignore")
    if not ok then
        return globs
    end
    for raw in string.gmatch(text, "[^\r\n]+") do
        local line = string.match(raw, "^%s*(.-)%s*$")
        if line ~= "" and not string.match(line, "^[#!]") and not string.find(line, "[", 1, true) then
            line = string.gsub(string.gsub(line, "^/", ""), "/$", "")
            if line ~= "" and #line <= 200 then
                table.insert(globs, line)
            end
        end
    end
    return globs
end

local function watch(repo)
    if watched >= MAX_WATCHED then
        return false
    end
    local function changed()
        h7.after(1, function() refresh(repo) end)
    end
    local ignore = table.clone(WATCH_IGNORES)
    for _, glob in gitignore_globs(repo.root) do
        if #ignore >= 30 then
            break
        end
        table.insert(ignore, glob)
    end
    local ok, tree = pcall(h7.fs.watch, repo.root, { recursive = true, ignore = ignore, debounce_ms = 300 }, changed)
    if not ok then
        return false
    end
    local ok2, meta = pcall(h7.fs.watch, repo.gitdir,
        { recursive = true, ignore = GITDIR_IGNORES, ignore_defaults = false, debounce_ms = 300 }, changed)
    if not ok2 then
        -- A linked worktree's git folder can lie outside the project: poll for HEAD and refs.
        tree:close()
        return false
    end
    repo.watches = { tree, meta }
    watched += 1
    return true
end

local function discover(session: string, cwd: string)
    local ok, r = pcall(git, cwd, { "rev-parse", "--show-toplevel", "--absolute-git-dir" }, 5000)
    if not ok or r.code ~= 0 then
        roots[session] = false
        return
    end
    local root, gitdir = string.match(r.stdout, "^([^\r\n]+)\r?\n([^\r\n]+)")
    if not root then
        roots[session] = false
        return
    end
    roots[session] = root
    local repo = repos[root]
    if not repo then
        repo = { root = root, gitdir = gitdir, sessions = {}, busy = false, again = false }
        repos[root] = repo
        if not watch(repo) then
            repo.poll = h7.every(POLL_MS, function() refresh(repo) end)
        end
    end
    repo.sessions[session] = true
    refresh(repo)
end

local function forget(session: string)
    local root = roots[session]
    roots[session] = false -- an exited session is never looked up again
    local bar = bars[session]
    if bar then
        pcall(h7.ui.clear, "statusline", bar.id)
        bars[session] = nil
    end
    local repo = root and repos[root]
    if not repo then
        return
    end
    repo.sessions[session] = nil
    if next(repo.sessions) == nil then
        for _, w in repo.watches or {} do
            pcall(w.close, w)
        end
        if repo.watches then
            watched -= 1
        end
        if repo.poll then
            repo.poll:cancel()
        end
        repos[root] = nil
    end
end

-- The session's repository root, found now if it was not yet; raises outside a repository.
local function root_of(ctx): string
    if type(ctx.cwd) ~= "string" then
        error({ code = "invalid_argument", message = "git needs a session" })
    end
    if roots[ctx.session] == nil then
        discover(ctx.session, ctx.cwd)
    end
    local root = roots[ctx.session]
    if not root then
        error({ code = "not_found", message = ctx.cwd .. " is not in a git repository" })
    end
    return root
end

h7.status(function(ctx)
    if roots[ctx.session] == nil then
        -- No git in a status function (100 ms): look for the repository right after.
        if not pending[ctx.session] then
            pending[ctx.session] = true
            local session, cwd = ctx.session, ctx.cwd
            h7.after(1, function()
                if roots[session] == nil then
                    discover(session, cwd)
                end
                pending[session] = nil
            end)
        end
        return nil
    end
    if not h7.settings.get("status") then
        return nil
    end
    return status_text(ctx.session)
end)

h7.on("session_exited", function(_, ctx)
    forget(ctx.session)
end)

----------------------------------------------------------------------------------------------
-- /diff

local function cut(line: string): string
    if #line > LINE_BYTES then
        return string.sub(line, 1, LINE_BYTES) .. "…"
    end
    return line
end

local function diff_line(line: string)
    local c = string.sub(line, 1, 1)
    if string.match(line, "^diff %-%-git") or string.match(line, "^index ") or string.match(line, "^%-%-%- ")
        or string.match(line, "^%+%+%+ ") or string.match(line, "^new file") or string.match(line, "^deleted file") then
        return { text = cut(line), style = "dim" }
    elseif c == "@" then
        return { text = cut(line), style = "accent" }
    elseif c == "+" then
        return { text = cut(line), style = "ok" }
    elseif c == "-" then
        return { text = cut(line), style = "error" }
    end
    return cut(line)
end

-- { { path, added, deleted, untracked? } } for the working tree (or the index, with staged).
local function changed_files(root: string, staged: boolean, path: string?)
    local args = { "diff", "--numstat", "--no-renames" }
    if staged then
        table.insert(args, "--cached")
    end
    table.insert(args, "--")
    if path then
        table.insert(args, path)
    end
    local r = git(root, args)
    if r.code ~= 0 then
        error({ code = "failed", message = failed("git diff", r) })
    end
    local files = {}
    for line in string.gmatch(r.stdout, "[^\r\n]+") do
        local added, deleted, name = string.match(line, "^(%S+)\t(%S+)\t(.+)$")
        if name then
            table.insert(files, { path = name, added = added, deleted = deleted })
        end
    end
    if not staged then
        local u = git(root, { "ls-files", "--others", "--exclude-standard", "-z", "--", path or "." })
        if u.code == 0 then
            for _, name in string.split(u.stdout, "\0") do
                if name ~= "" then
                    table.insert(files, { path = name, untracked = true })
                end
            end
        end
    end
    return files
end

local function file_diff(root: string, file, staged: boolean): { any }
    local r
    if file.untracked then
        -- Exit 1 means "they differ", which a new file always does.
        r = git(root, { "diff", "--no-index", "--", "/dev/null", file.path })
    else
        local args = { "diff" }
        if staged then
            table.insert(args, "--cached")
        end
        table.insert(args, "--")
        table.insert(args, file.path)
        r = git(root, args)
    end
    local lines = {}
    local total = 0
    for line in string.gmatch(r.stdout, "([^\n]*)\n?") do
        total += 1
        if total <= DIFF_LINES then
            table.insert(lines, diff_line((string.gsub(line, "\r$", ""))))
        end
    end
    while #lines > 0 and lines[#lines] == "" do
        table.remove(lines)
        total -= 1
    end
    if total > DIFF_LINES then
        table.insert(lines, { text = string.format("… %d more lines (git diff -- %s)", total - DIFF_LINES, file.path), style = "dim" })
    end
    if #lines == 0 then
        lines[1] = { text = "no textual difference (a binary file or a mode change)", style = "dim" }
    end
    return lines
end

local function hint(file): string
    if file.untracked then
        return "new"
    end
    if file.added == "-" then
        return "binary"
    end
    return string.format("+%s −%s", file.added, file.deleted)
end

h7.command("diff", {
    description = "Show the changed files; Enter shows one file's diff",
    args = {
        { name = "what", type = "rest", optional = true, description = "[staged] [path]" },
    },
}, function(args, ctx)
    local root = root_of(ctx)
    local rest = args.what or ""
    local staged = false
    local first, after = string.match(rest, "^%s*(%S*)%s*(.-)%s*$")
    if first == "staged" or first == "--staged" or first == "--cached" then
        staged = true
        rest = after
    end
    local path = if rest ~= "" then rest else nil
    local files = changed_files(root, staged, path)
    local what = if staged then "staged" else "unstaged"
    if #files == 0 then
        ctx.notice("no " .. what .. " changes" .. (if path then " in " .. path else ""))
        return
    end
    local items, by_id = {}, {}
    for i, file in files do
        local id = "f" .. i
        by_id[id] = file
        items[i] = { id = id, text = file.path, hint = hint(file) }
    end
    local shown = pcall(ctx.overlay, {
        id = "diff",
        title = string.format("%d %s files · Enter: diff", #files, what),
        widget = { type = "list", items = items },
        on_submit = function(id, octx)
            local file = by_id[id]
            if not file then
                return
            end
            octx.overlay({
                id = "file",
                title = shorten(file.path, 60),
                widget = { type = "text", lines = file_diff(root, file, staged) },
            })
        end,
    })
    if not shown then
        -- A window without plugin UI (h7 attach, h7 run): the summary as a notice.
        local lines = {}
        for i, file in files do
            if i > 40 then
                table.insert(lines, string.format("… %d more", #files - 40))
                break
            end
            table.insert(lines, string.format("%s  %s", hint(file), file.path))
        end
        ctx.notice(string.format("%d %s files:\n%s", #files, what, table.concat(lines, "\n")))
    end
end)

----------------------------------------------------------------------------------------------
-- /commit

local MESSAGE_DIFF = 48 * 1024      -- bytes of diff the agent is shown
local MESSAGE_TIMEOUT = 600 * 1000  -- how long the agent may take, a turn in flight included
local MESSAGE_BYTES = 4096          -- the longest message kept

local WRITER_PROMPT = [[From the git plugin: write a git commit message for the change below. You made this change, so say why it was made, not only what it does. Reply with the message and nothing else: no preamble, no code fences, no tool calls other than h7_reply. You may answer with h7_reply and data = { "message": "<the message>" }.

- First line: a summary of at most 72 characters, in the style of the recent subjects below.
- Then, only if the change needs it, a blank line and a short body saying why.

Recent subjects:
%s

The change (%s):
%s]]

-- Runs `git commit` in a task (hooks may take longer than a command's 10 s) and reports.
local function commit(ctx, root: string, all: boolean, message: string)
    local argv = { "commit", "--quiet" }
    if all then
        table.insert(argv, "--all")
    end
    table.insert(argv, "-m")
    table.insert(argv, message)
    h7.task.spawn(function()
        local r = git(root, argv, 300000)
        if r.code ~= 0 then
            local out = string.gsub(r.stdout .. r.stderr, "%s+$", "")
            ctx.notice("commit failed:\n" .. string.sub(out, -2000), "warn")
            return
        end
        local show = git(root, { "log", "-1", "--format=%h%x09%s", "--shortstat" })
        local hash, subject = string.match(show.stdout, "^(%S+)\t([^\n]*)")
        local stat = string.match(show.stdout, "\n%s*(%d+ files? changed[^\n]*)") or ""
        ctx.notice(string.format("committed %s %s%s", hash or "?", subject or message,
            if stat ~= "" then " (" .. stat .. ")" else ""))
        local repo = repos[root]
        if repo then
            refresh(repo)
        end
    end)
end

-- The message as the agent gave it, cleaned: no fences around it, no trailing space, and none of
-- the tunnel's own lines (an auto-reply is the turn's final text, which may echo them).
local function clean_message(text: string): string?
    text = string.gsub(text, "\r", "")
    local kept = {}
    for line in string.gmatch(text .. "\n", "([^\n]*)\n") do
        if not string.find(line, "%[h7 message msg_%x+ · .-%]%s*$")
            and not string.match(line, "^%s*%[answer with h7_reply id=msg_%x+%]%s*$") then
            table.insert(kept, line)
        end
    end
    text = table.concat(kept, "\n")
    text = string.match(text, "^%s*(.-)%s*$") or ""
    local fenced = string.match(text, "^```[%w-]*\n(.-)\n```$")
    if fenced then
        text = string.match(fenced, "^%s*(.-)%s*$") or ""
    end
    local lines = {}
    for line in string.gmatch(text .. "\n", "([^\n]*)\n") do
        table.insert(lines, (string.gsub(line, "%s+$", "")))
    end
    text = table.concat(lines, "\n")
    if text == "" then
        return nil
    end
    if #text > MESSAGE_BYTES then
        text = string.sub(text, 1, MESSAGE_BYTES)
    end
    return text
end

local function message_of(e: any): string
    return tostring(if type(e) == "table" then e.message else e)
end

-- What a failed ask says to the user.
local ASK_ERRORS = {
    timeout = "the agent did not answer in time",
    exited = "the session has exited",
    refused = "the message was refused",
    deadlock = "the session is waiting on another session that waits on it",
    limit = "too many messages at once; try again shortly",
}

-- Asks the session that made the change for the message, over AgentTunnel. The ask waits for the
-- turn boundary if a turn is in flight; an agent that does not call h7_reply is answered for by
-- H7 with its turn's final text.
local function write_message(ctx, root: string, all: boolean): string
    if not h7.has("tunnel") then
        error({ code = "failed", message = "this h7 has no AgentTunnel; update h7, or use /commit -m <message>" })
    end
    -- Before the first commit there is no HEAD: everything to commit is in the index.
    local born = git(root, { "rev-parse", "--verify", "--quiet", "HEAD" }).code == 0
    local diff_args = if all and born then { "diff", "HEAD", "--stat", "--patch", "--no-ext-diff" } else { "diff", "--cached", "--stat", "--patch", "--no-ext-diff" }
    local d = git(root, diff_args, 30000)
    if d.code ~= 0 then
        error({ code = "failed", message = failed("git diff", d) })
    end
    if string.match(d.stdout, "^%s*$") then
        error({ code = "invalid_argument", message = if all then "nothing to commit" else "nothing staged: stage files with git add, or use /commit --all" })
    end
    local diff = d.stdout
    if #diff > MESSAGE_DIFF then
        diff = string.sub(diff, 1, MESSAGE_DIFF) .. "\n… (diff cut)"
    end
    local log = git(root, { "log", "-10", "--format=%s" })
    local subjects = if log.code == 0 and log.stdout ~= "" then log.stdout else "(no commits yet)\n"
    local prompt = string.format(WRITER_PROMPT, subjects, if all then "every tracked change" else "the staged files", diff)
    local ok, reply = pcall(h7.tunnel.ask, "session:" .. ctx.session, prompt, {
        subject = "commit message",
        timeout = MESSAGE_TIMEOUT,
    })
    if not ok then
        local code = if type(reply) == "table" then reply.code else nil
        error({ code = "failed", message = (code and ASK_ERRORS[code]) or message_of(reply) })
    end
    local data = if type(reply.data) == "table" then reply.data else {}
    if data.error then
        error({ code = "failed", message = "the agent's turn failed: " .. string.sub(tostring(reply.body), 1, 300) })
    end
    local text = if type(data.message) == "string" then data.message else reply.body
    local message = clean_message(tostring(text or ""))
    if not message then
        error({ code = "failed", message = "the agent gave an empty message" })
    end
    return message
end

-- Shows the written message and commits what the user picks: as is, edited, or not at all.
local function confirm(ctx, root: string, all: boolean, message: string)
    local subject = string.match(message, "^[^\n]*") or message
    local body_lines = 0
    for _ in string.gmatch(message, "\n") do
        body_lines += 1
    end
    local shown = type(ctx.client) == "number" and pcall(h7.ui.pick, {
        id = "commit",
        client = ctx.client,
        session = ctx.session,
        title = "Commit: " .. subject .. (if body_lines > 0 then string.format(" (+%d lines)", body_lines) else ""),
        items = {
            { label = "Commit", hint = if all then "every tracked change" else "the staged files", value = "commit" },
            { label = "Cancel", value = "cancel" },
        },
        text = { label = "Edit…", initial = message, placeholder = "commit message" },
        on_pick = function(value, pctx)
            if value == "commit" then
                commit(pctx, root, all, message)
            elseif type(value) == "table" and type(value.text) == "string" then
                local edited = clean_message(value.text)
                if edited then
                    commit(pctx, root, all, edited)
                else
                    pctx.notice("empty message: nothing committed", "warn")
                end
            end
        end,
    })
    if not shown then
        -- A window without plugin UI (h7 attach, h7 run): the suggestion, to use with -m.
        ctx.notice("suggested commit message:\n" .. message .. "\n\n/commit " .. (if all then "--all " else "") .. "-m <message> commits it")
    end
end

h7.command("commit", {
    description = "Commit the staged changes, with your message or one the agent writes (--all: every tracked change)",
    args = {
        { name = "message", type = "rest", optional = true, description = "[--all] [-m <message>]" },
    },
}, function(args, ctx)
    local root = root_of(ctx)
    local rest = args.message or ""
    local all = false
    while true do
        local flag, after = string.match(rest, "^%s*(%-%S*)%s*(.-)$")
        if flag == "--all" or flag == "-a" then
            all = true
            rest = after
        elseif flag == "-m" then
            rest = after
            break
        elseif flag and flag ~= "" then
            error({ code = "invalid_argument", message = "unknown option " .. flag .. "; usage: /commit [--all] [-m <message>]" })
        else
            break
        end
    end
    local message = string.match(rest, "^%s*(.-)%s*$") or ""
    if message ~= "" then
        commit(ctx, root, all, message)
        return
    end
    ctx.notice("asking the agent for a commit message…")
    h7.task.spawn(function()
        local ok, written = pcall(write_message, ctx, root, all)
        if not ok then
            local why = if type(written) == "table" then written.message else tostring(written)
            ctx.notice("no commit message: " .. tostring(why), "warn")
            return
        end
        confirm(ctx, root, all, written)
    end, { timeout = MESSAGE_TIMEOUT + 60 * 1000 })
end)

-- An answer that comes after its ask gave up lands in this plugin's inbox: drop it there, so
-- the inbox never fills up.
if h7.has("tunnel") then
    pcall(h7.tunnel.on, function(_msg) end)
end

----------------------------------------------------------------------------------------------
-- The agent's tool

h7.tool({
    name = "git_status",
    description = "The repository's branch, upstream, ahead/behind counts and changed files, "
        .. "as data. Each file has `staged` and `unstaged` states (git's porcelain letters: "
        .. "M modified, A added, D deleted, R renamed, T type change, . unchanged).",
    input_schema = { type = "object", properties = {} },
}, function(_, ctx)
    local root = root_of(ctx)
    local r = git(root, { "status", "--porcelain=v2", "--branch", "-z" })
    if r.code ~= 0 then
        error({ code = "failed", message = failed("git status", r) })
    end
    local s = parse_status(r.stdout)
    local files = {}
    for i, f in s.files do
        if i > TOOL_FILES then
            break
        end
        table.insert(files, f)
    end
    local untracked = {}
    for i, p in s.untracked do
        if i > TOOL_FILES then
            break
        end
        table.insert(untracked, p)
    end
    return {
        root = root,
        branch = s.head or h7.null,
        detached = s.head == nil,
        commit = s.oid,
        upstream = s.upstream or h7.null,
        ahead = s.ahead,
        behind = s.behind,
        files = h7.json.array(files),
        untracked = h7.json.array(untracked),
        truncated = #s.files > TOOL_FILES or #s.untracked > TOOL_FILES,
    }
end)
