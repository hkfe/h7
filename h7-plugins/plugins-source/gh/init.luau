-- gh: the pull request of the branch each session is on, through the GitHub CLI: its CI in the
-- status line, a toast when CI finishes, /pr for the checks, and /pr fix to hand failed CI logs
-- to the agent.

local checks = require("lib/checks")

local MAX_SLOTS = 4           -- status bars (ids status1..4), one per session, LRU reused
local PENDING_MS = 15 * 1000  -- poll interval while checks run
local ERROR_MS = 5 * 60 * 1000 -- after gh failed (no auth, not a GitHub remote, offline)
local AFTER_TURN_MS = 5 * 1000 -- a turn may have pushed: look again shortly after
local LOG_LINES = 120         -- lines of a failed job's log passed on
local LOG_BYTES = 6 * 1024    -- bytes of one failed job's log passed on
local MAX_LOGS = 3            -- failed jobs whose logs /pr fix fetches
local FIELDS = "number,title,url,state,isDraft,reviewDecision,mergeable,headRefName,statusCheckRollup"

h7.setting("status", {
    type = "boolean",
    default = true,
    description = "Show the branch's pull request and its CI in the status line",
})
h7.setting("notify", {
    type = "boolean",
    default = true,
    description = "Toast when the CI of a session's pull request finishes",
})
h7.setting("poll_seconds", {
    type = "number",
    default = 60,
    description = "How often to look at a pull request whose CI is not running (15 to 3600)",
})

type Repo = {
    root: string,
    pr: any?,          -- the last `gh pr view` answer, nil when the branch has none
    error: string?,    -- why gh failed, when it did
    overall: string?,  -- the checks' overall state at the last look
    running: boolean,  -- some check had not finished at the last look
    timer: any?,
    busy: boolean,
    looked: number,
}

local repos: { [string]: Repo } = {}
local roots: { [string]: string | false } = {} -- session -> repository root, false outside one
local pending: { [string]: boolean } = {}
local bars: { [string]: { id: string, used: number } } = {}

----------------------------------------------------------------------------------------------
-- Programs

local function trim(text: string): string
    return string.match(text, "^%s*(.-)%s*$") or ""
end

local function run(program: string, args: { string }, cwd: string, timeout: number?)
    local ok, r = pcall(h7.exec, program, args, { cwd = cwd, timeout = timeout or 30000 })
    if not ok then
        local why = if type(r) == "table" then r.message else tostring(r)
        return { code = -1, stdout = "", stderr = tostring(why) }
    end
    return r
end

local function why(r): string
    local text = trim(r.stderr)
    if text == "" then
        text = trim(r.stdout)
    end
    return if text ~= "" then text else "exit " .. tostring(r.code)
end

----------------------------------------------------------------------------------------------
-- The status line

local function sessions_in(root: string): { string }
    local out = {}
    for session, r in roots do
        if r == root then
            table.insert(out, session)
        end
    end
    return out
end

local function segments_of(session: string)
    local root = roots[session]
    local repo = root and repos[root]
    if not repo or not repo.pr then
        return nil
    end
    return checks.segments(repo.pr)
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
    pcall(h7.ui.statusline, row, { id = bar.id, session = session, priority = 5 })
end

----------------------------------------------------------------------------------------------
-- Looking at the pull request

local schedule

-- A toast once every check is done, after some were running.
local function finished(repo: Repo, was_running: boolean)
    local now = repo.overall
    if not was_running or repo.running or (now ~= "pass" and now ~= "fail") or not h7.settings.get("notify") then
        return
    end
    local pr = repo.pr
    if now == "pass" then
        pcall(h7.ui.notify, string.format("#%d CI passed: %s", pr.number, pr.title), { level = "info" })
        return
    end
    local names = {}
    for _, c in checks.list(pr.statusCheckRollup) do
        if c.state == "fail" then
            table.insert(names, c.name)
        end
    end
    pcall(h7.ui.notify, string.format("#%d CI failed: %s · /pr fix", pr.number, table.concat(names, ", ")), { level = "warn" })
end

-- Runs `gh pr view` for the repository's current branch and redraws its sessions.
local function look(repo: Repo)
    -- A look cut short by its job's budget never clears `busy`: a stale mark does not count.
    if repo.busy and h7.now() - repo.looked < 30000 then
        return
    end
    repo.busy = true
    repo.looked = h7.now()
    -- Within a timer callback's 10 s.
    local r = run("gh", { "pr", "view", "--json", FIELDS }, repo.root, 8000)
    repo.busy = false
    repo.looked = h7.now()
    local was_running = repo.running
    if r.code == 0 then
        local ok, pr = pcall(h7.json.decode, r.stdout)
        if ok and type(pr) == "table" then
            repo.pr, repo.error = pr, nil
            local list = checks.list(pr.statusCheckRollup)
            repo.overall = checks.overall(list)
            repo.running = checks.count(list).pending > 0
        else
            repo.pr, repo.error, repo.overall, repo.running = nil, "gh gave no pull request data", nil, false
        end
    else
        local text = why(r)
        if string.find(string.lower(text), "no pull requests found", 1, true) then
            repo.pr, repo.error = nil, nil
        else
            repo.pr, repo.error = nil, text
        end
        repo.overall, repo.running = nil, false
    end
    finished(repo, was_running)
    for _, session in sessions_in(repo.root) do
        refresh_bar(session)
    end
    schedule(repo)
end

-- The next look: soon while CI runs, rarely after an error, else every poll_seconds.
schedule = function(repo: Repo, delay: number?)
    if repo.timer then
        pcall(repo.timer.cancel)
        repo.timer = nil
    end
    if #sessions_in(repo.root) == 0 then
        repos[repo.root] = nil
        return
    end
    if not delay then
        local poll = math.clamp(tonumber(h7.settings.get("poll_seconds")) or 60, 15, 3600) * 1000
        delay = if repo.error then ERROR_MS elseif repo.running then PENDING_MS else poll
    end
    repo.timer = h7.after(delay :: number, function()
        repo.timer = nil
        look(repo)
    end)
end

local function discover(session: string, cwd: string)
    local r = run("git", { "rev-parse", "--show-toplevel" }, cwd, 10000)
    if r.code ~= 0 then
        roots[session] = false
        return
    end
    local root = trim(r.stdout)
    roots[session] = root
    local repo = repos[root]
    if not repo then
        repo = { root = root, pr = nil, error = nil, overall = nil, running = false, timer = nil, busy = false, looked = 0 }
        repos[root] = repo
        look(repo)
    else
        refresh_bar(session)
    end
end

local function forget(session: string)
    local bar = bars[session]
    if bar then
        pcall(h7.ui.clear, "statusline", bar.id)
        bars[session] = nil
    end
    -- False, not nil: a discovery still scheduled for it must not bring it back.
    roots[session] = false
end

h7.status(function(ctx)
    if roots[ctx.session] == nil then
        -- No programs in a status function (100 ms): look for the repository right after.
        if not pending[ctx.session] and type(ctx.cwd) == "string" then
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
    local segs = segments_of(ctx.session)
    if not segs then
        return nil
    end
    local parts = {}
    for i, seg in segs do
        parts[i] = seg.text
    end
    return table.concat(parts, " ")
end)

-- The agent may have pushed or opened a PR in that turn.
h7.on("turn_completed", function(_, ctx)
    local root = roots[ctx.session]
    local repo = root and repos[root]
    if repo then
        schedule(repo, AFTER_TURN_MS)
    end
end)

h7.on("session_exited", function(_, ctx)
    forget(ctx.session)
end)

----------------------------------------------------------------------------------------------
-- Commands and the tool

local function repo_of(ctx): Repo
    if type(ctx.cwd) ~= "string" then
        error({ code = "invalid_argument", message = "/pr runs in a session" })
    end
    if roots[ctx.session] == nil then
        discover(ctx.session, ctx.cwd)
    end
    local root = roots[ctx.session]
    if not root then
        error({ code = "not_found", message = ctx.cwd .. " is not in a git repository" })
    end
    local repo = repos[root]
    if not repo then
        discover(ctx.session, ctx.cwd)
        repo = repos[root]
    end
    return repo :: Repo
end

-- A fresh look, or why there is nothing to show.
local function current(repo: Repo)
    look(repo)
    if repo.error then
        error({ code = "failed", message = "gh: " .. repo.error })
    end
    if not repo.pr then
        error({ code = "not_found", message = "this branch has no pull request; gh pr create opens one" })
    end
    return repo.pr
end

local GLYPH = { pass = "✓", fail = "✗", pending = "●", skip = "–" }
local STYLE = { pass = "ok", fail = "error", pending = "warn", skip = "dim" }

local function failed_log(root: string, c): string?
    if not c.job then
        return nil
    end
    local r = run("gh", { "run", "view", "--job", c.job, "--log-failed" }, root, 60000)
    if r.code ~= 0 or trim(r.stdout) == "" then
        return nil
    end
    return checks.log_tail(r.stdout, LOG_LINES, LOG_BYTES)
end

local function header(pr): string
    local parts = { string.format("#%d %s", pr.number, tostring(pr.title)) }
    if pr.isDraft then
        table.insert(parts, "draft")
    end
    local review = tostring(pr.reviewDecision or "")
    if review ~= "" then
        table.insert(parts, string.lower((string.gsub(review, "_", " "))))
    end
    if pr.mergeable == "CONFLICTING" then
        table.insert(parts, "conflicts")
    end
    return table.concat(parts, " · ")
end


-- Hands `text` to the agent of `session` as an AgentTunnel message from this plugin (a turn of
-- its own, or context for the user's next message when the agent is busy). Returns nil when
-- it was sent, else what went wrong, for a notice.
local function hand_to_agent(command: string, session: string?, subject: string, text: string): string?
    if not h7.has("tunnel") then
        error({ code = "failed", message = command .. " needs an h7 with AgentTunnel (h7.tunnel); update h7" }, 0)
    end
    if session == nil then
        error({ code = "invalid_argument", message = command .. " needs a session" }, 0)
    end
    local ok, e = pcall(h7.tunnel.send, "session:" .. session, text, { subject = subject, deliver = "turn" })
    if ok then
        return nil
    end
    local code = if type(e) == "table" then e.code else nil
    local why = tostring(if type(e) == "table" then e.message else e)
    if code == "refused" then
        return "the session refused the message (" .. why .. ")"
    elseif code == "exited" or code == "not_found" then
        return "the session is gone"
    elseif code == "limit" then
        return "too many messages for now (" .. why .. "); try again in a minute"
    end
    return "could not send: " .. why
end

h7.command("pr", {
    description = "The branch's pull request and its checks; /pr fix hands failed CI logs to the agent",
    args = {
        { name = "sub", type = "enum", values = { "fix" }, optional = true },
    },
}, function(args, ctx)
    local repo = repo_of(ctx)
    local root = repo.root
    if args.sub == "fix" then
        if not h7.has("tunnel") then
            error({ code = "failed", message = "/pr fix needs an h7 with AgentTunnel (h7.tunnel); update h7" }, 0)
        end
        ctx.notice("fetching the failed logs…")
        h7.task.spawn(function()
            local ok, pr = pcall(current, repo)
            if not ok then
                ctx.notice(if type(pr) == "table" then tostring(pr.message) else tostring(pr), "warn")
                return
            end
            local failed = {}
            for _, c in checks.list(pr.statusCheckRollup) do
                if c.state == "fail" then
                    table.insert(failed, c)
                end
            end
            if #failed == 0 then
                ctx.notice(string.format("#%d has no failed checks", pr.number))
                return
            end
            local parts = {
                string.format("CI failed on pull request #%d (%s, branch %s). Find the cause of each failure below and fix it.",
                    pr.number, tostring(pr.title), tostring(pr.headRefName)),
            }
            for i, c in failed do
                local title = c.name .. (if c.workflow then " (" .. c.workflow .. ")" else "")
                local log = if i <= MAX_LOGS then failed_log(root, c) else nil
                if log then
                    table.insert(parts, string.format("### %s\n\n```\n%s\n```", title, log))
                else
                    table.insert(parts, string.format("### %s\n\n%s, no log here%s", title, string.lower(c.conclusion),
                        if c.url then ": " .. c.url else ""))
                end
            end
            local subject = string.format("CI failures on #%d: %s", pr.number, string.sub(string.gsub(tostring(pr.title), "[%c]", " "), 1, 80))
            local failed_send = hand_to_agent("/pr fix", ctx.session, subject, table.concat(parts, "\n\n"))
            if failed_send then
                ctx.notice("/pr fix: " .. failed_send, "warn")
            end
        end, { timeout = 5 * 60 * 1000 })
        return
    end
    h7.task.spawn(function()
        local ok, pr = pcall(current, repo)
        if not ok then
            ctx.notice(if type(pr) == "table" then tostring(pr.message) else tostring(pr), "warn")
            return
        end
        local list = checks.list(pr.statusCheckRollup)
        local n = checks.count(list)
        local items, plain = {}, { header(pr), tostring(pr.url) }
        for i, c in list do
            table.insert(items, {
                id = tostring(i),
                text = { { text = GLYPH[c.state], style = STYLE[c.state] }, " " .. c.name },
                hint = c.workflow or "",
            })
            table.insert(plain, string.format("%s %s%s", GLYPH[c.state], c.name, if c.workflow then "  (" .. c.workflow .. ")" else ""))
        end
        local title = string.format("%s · %d/%d passed%s", header(pr), n.pass, n.total - n.skip,
            if n.fail > 0 then " · Enter on ✗: its log" else "")
        local shown = pcall(ctx.overlay, {
            id = "pr",
            title = title,
            widget = { type = "list", items = items, empty = "no checks" },
            on_submit = function(id, octx)
                local c = list[tonumber(id) or 0]
                if not c or c.state ~= "fail" then
                    return
                end
                local log = failed_log(root, c)
                local lines = {}
                for line in string.gmatch(log or ((c.url or "no log") .. "\n"), "([^\n]*)\n?") do
                    table.insert(lines, line)
                end
                octx.overlay({ id = "log", title = c.name, widget = { type = "text", lines = lines } })
            end,
        })
        if not shown then
            ctx.notice(table.concat(plain, "\n"))
        end
    end, { timeout = 2 * 60 * 1000 })
end)

h7.tool({
    name = "pr_status",
    description = "The pull request of the current branch (GitHub): state, review decision, mergeability and each CI check's state",
    input_schema = { type = "object", properties = {} },
    timeout_ms = 60000,
}, function(_, ctx)
    local repo = repo_of(ctx)
    look(repo)
    if repo.error then
        error({ code = "failed", message = "gh: " .. repo.error })
    end
    local pr = repo.pr
    if not pr then
        return { none = "this branch has no pull request" }
    end
    local out = {}
    for _, c in checks.list(pr.statusCheckRollup) do
        table.insert(out, { name = c.name, workflow = c.workflow, state = c.state, conclusion = c.conclusion, url = c.url })
    end
    return {
        number = pr.number,
        title = pr.title,
        url = pr.url,
        state = pr.state,
        draft = pr.isDraft,
        review = pr.reviewDecision,
        mergeable = pr.mergeable,
        branch = pr.headRefName,
        overall = checks.overall(checks.list(pr.statusCheckRollup)),
        checks = out,
    }
end)
