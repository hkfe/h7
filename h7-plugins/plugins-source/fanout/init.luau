-- fanout: N sessions try the same task in their own worktrees, each from a different angle;
-- then compare them side by side and keep one.
--
-- Transport: one h7.workflow per run; each attempt is a parallel branch that asks its session
-- over AgentTunnel (h7.tunnel.ask). The agent answers with h7_reply (the summary, maybe as
-- structured data) or, if it forgets, H7's auto-reply brings the final text of its turn.

local wt = require("@worktree")

local MIN_N, MAX_N = 2, 6
local SUMMARY_CHARS = 600
-- The longest one tunnel ask may wait.
local ASK_MAX_MS = 1800000
local USAGE = "usage: /fanout <N> [--backends a,b] [--from <base>] <task> | /fanout list | "
    .. "/fanout keep <n> [--rebase] | /fanout drop | /fanout stop"

local DEFAULT_ANGLES = {
    "Take the most direct approach.",
    "Prefer the smallest change that fully solves it.",
    "Prefer the most robust solution, with tests for the edge cases.",
    "Question the obvious approach first and try a different design if it is better.",
    "Optimise for readability: code a newcomer understands at once.",
    "Look for an existing helper or pattern in the codebase and build on it.",
}

h7.setting("angles", {
    type = "string",
    default = "",
    description = "Angles given to the attempts, separated by ';' (\"\" = six built-in ones; \"none\" = the same prompt for all)",
})
h7.setting("timeout_min", {
    type = "number",
    default = 120,
    description = "Most minutes a run's attempts may take (1 to 240)",
})

local runs = {}   -- run id -> run
local keep -- (run, index, rebase) -> summary; defined with drop below
local latest = {} -- author session -> its newest run id

local function invalid(message: string): never
    wt.fail(message, "invalid_argument")
end

local function message_of(e: any): string
    return tostring(if type(e) == "table" then e.message else e)
end

local function word(text: string): (string?, string)
    local w, rest = string.match(text, "^%s*(%S+)%s*(.*)$")
    return w, rest or ""
end

local function plural(n: number, what: string): string
    return string.format("%d %s%s", n, what, if n == 1 then "" else "s")
end

local function duration(ms: number): string
    local s = math.floor(ms / 1000)
    if s < 60 then
        return s .. "s"
    end
    return string.format("%dm%02ds", s // 60, s % 60)
end

local function angles(): { string }
    local setting = h7.settings.get("angles")
    if setting == "none" then
        return { "" }
    end
    if type(setting) ~= "string" or setting == "" then
        return DEFAULT_ANGLES
    end
    local out = {}
    for _, part in string.split(setting, ";") do
        local a = string.gsub(string.gsub(part, "^%s+", ""), "%s+$", "")
        if a ~= "" then
            table.insert(out, a)
        end
    end
    return if #out > 0 then out else DEFAULT_ANGLES
end

-- The last paragraph of an agent's final text: by the prompt's request, its summary.
local function summary_of(text: string?, data: any?): string
    if type(data) == "table" and type(data.summary) == "string" and data.summary ~= "" then
        text = data.summary
    end
    text = string.gsub(text or "", "%s+$", "")
    local last = string.match(text, "\n%s*\n(.-)$") or text
    last = string.gsub(last, "%s+", " ")
    if #last > SUMMARY_CHARS then
        last = string.sub(last, 1, SUMMARY_CHARS) .. "…"
    end
    return last
end

-- `+a −d in f files` from the last line of `git diff --stat`.
local function stat_of(text: string)
    local last = string.match(text, "([^\n]*)$") or ""
    local files = tonumber(string.match(last, "(%d+) files? changed")) or 0
    local plus = tonumber(string.match(last, "(%d+) insertions?")) or 0
    local minus = tonumber(string.match(last, "(%d+) deletions?")) or 0
    return { files = files, plus = plus, minus = minus }
end

local function prompt_for(task: string, i: number, n: number, angle: string): string
    local lines = {
        string.format(
            "Attempt %d of %d. %d agents work on the same task, each in its own git worktree; this folder and its branch are yours alone.",
            i,
            n,
            n
        ),
    }
    if angle ~= "" then
        table.insert(lines, "Your angle: " .. angle)
    end
    table.insert(lines, "Do the task completely here. Commit your work on this branch when it is done. End your reply with one short paragraph that summarises your approach and its trade-offs.")
    table.insert(lines, "Your final answer is your reply to this message: no need to call h7_reply.")
    table.insert(lines, "")
    table.insert(lines, "Task: " .. task)
    return table.concat(lines, "\n")
end

----------------------------------------------------------------------------------------------
-- AgentTunnel

-- A reply that comes after its ask stopped waiting (a timeout, /fanout stop) lands in this
-- plugin's inbox. Reading it keeps the inbox from filling up.
if h7.has("tunnel") then
    h7.tunnel.on(function(_msg) end)
end

-- ask: the attempt's answer as `(body, data)`. An attempt longer than one ask may wait is waited
-- for, and the result of its turn is the answer.
local function ask(session: string, text: string, i: number, timeout: number): (string, any)
    local ok, reply = pcall(h7.tunnel.ask, "session:" .. session, text, {
        subject = string.format("fanout attempt %d", i),
        timeout = math.min(timeout, ASK_MAX_MS),
    })
    if ok then
        if type(reply.data) == "table" and reply.data.error then
            error({ code = "failed", message = "its turn failed: " .. reply.body }, 0)
        end
        return reply.body, reply.data
    end
    if type(reply) == "table" and reply.code == "timeout" and timeout > ASK_MAX_MS then
        local r = h7.sessions.wait(session, { ["until"] = "idle", timeout = timeout - ASK_MAX_MS })
        if r.is_error then
            error({ code = "failed", message = "its turn failed: " .. tostring(r.result) }, 0)
        end
        return r.result or "", nil
    end
    error(reply, 0)
end

----------------------------------------------------------------------------------------------
-- Showing

local function row_of(a)
    local status = a.status
    local stat = a.stat
    return {
        id = tostring(a.index),
        cells = {
            tostring(a.index),
            a.backend,
            if status == "done" then { text = "done", style = "ok" }
                elseif status == "failed" then { text = "failed", style = "error" }
                else { text = status, style = "dim" },
            if stat then string.format("%d files +%d −%d", stat.files, stat.plus, stat.minus) else "",
            if a.ms then duration(a.ms) else "",
            a.angle,
        },
    }
end

local function show(run)
    local rows = {}
    for _, a in run.attempts do
        table.insert(rows, row_of(a))
    end
    pcall(h7.ui.panel, {
        id = "fanout-" .. run.id,
        region = "bottom",
        session = run.author,
        height = math.min(#rows + 2, 9),
        title = "Fanout " .. run.id .. " · Enter keeps one",
        widget = {
            type = "table",
            columns = {
                { title = "#", width = 3 },
                { title = "Backend", width = 8 },
                { title = "State", width = 8 },
                { title = "Change", width = 20 },
                { title = "Time", width = 7 },
                { title = "Angle" },
            },
            rows = rows,
        },
        on_submit = function(row, cx)
            local index = tonumber(if type(row) == "table" then row.id else row)
            local a = index and run.attempts[index]
            if not a then
                return
            end
            h7.ui.pick({
                client = cx.client,
                title = "Attempt " .. index,
                items = {
                    { label = "Keep it", hint = "commit, merge into " .. tostring(run.base), value = "keep" },
                    { label = "Open its session", hint = a.session, value = "open" },
                    { label = "Show its summary", value = "summary" },
                },
                on_pick = function(choice, pcx)
                    if choice == "keep" then
                        pcx.notice("keeping attempt " .. index .. "…")
                        h7.task.spawn(function()
                            local ok, e = pcall(function()
                                pcx.notice(keep(run, index, false))
                            end)
                            if not ok then
                                pcx.notice("/fanout keep failed: " .. message_of(e), "error")
                            end
                        end)
                    elseif choice == "open" then
                        pcx.switch_session(a.session)
                    else
                        pcx.notice(string.format("attempt %d: %s", index, a.summary or "(no summary yet)"))
                    end
                end,
            })
        end,
    })
end

local function report(run): string
    local lines = { string.format("fanout %s: %s finished", run.id, plural(#run.attempts, "attempt")) }
    for _, a in run.attempts do
        local change = if a.stat and a.stat.files > 0
            then string.format("%s +%d −%d", plural(a.stat.files, "file"), a.stat.plus, a.stat.minus)
            else "no changes"
        table.insert(lines, string.format(
            "%d. %s · %s · %s · %s",
            a.index,
            a.backend,
            if a.status == "done" then change else a.status .. ": " .. tostring(a.error),
            if a.ms then duration(a.ms) else "?",
            a.summary or ""
        ))
    end
    table.insert(lines, "keep one with /fanout keep <n>; /fanout drop removes the rest")
    return table.concat(lines, "\n")
end

----------------------------------------------------------------------------------------------
-- Keep and drop (by worktree name, so they work after a reload too)

local function attempts_on_disk(repo, id: string)
    local out = {}
    for _, item in wt.list(repo) do
        local rid, n = string.match(item.name, "^fanout%-(%x+)%-(%d+)$")
        if rid == id then
            out[tonumber(n)] = item
        end
    end
    return out
end

local function newest_run_on_disk(repo): string?
    local best, best_name = nil, nil
    for _, item in wt.list(repo) do
        local rid = string.match(item.name, "^fanout%-(%x+)%-%d+$")
        if rid then
            -- Ids grow with time (hex of the clock), so the largest is the newest.
            local key = string.rep("0", 16 - #rid) .. rid
            if best == nil or key > best then
                best, best_name = key, rid
            end
        end
    end
    return best_name
end

local function close_sessions_of(repo, name: string)
    for _, s in h7.sessions.list() do
        local labels = s.labels or {}
        if labels.worktree == name and labels["worktree-repo"] == repo.id and s.state ~= "exited" then
            pcall(h7.sessions.close, s.id)
        end
    end
end

keep = function(run, index: number, rebase: boolean): string
    local repo = run.repo
    local items = attempts_on_disk(repo, run.id)
    local item = items[index]
    if not item then
        invalid("fanout " .. run.id .. " has no attempt " .. index)
    end
    if wt.dirty(item.path) then
        wt.git(item.path, { "add", "-A" })
        local subject = string.sub(string.gsub(run.task or "fanout attempt", "%s+", " "), 1, 60)
        wt.git(item.path, { "commit", "-q", "-m", subject .. " (fanout attempt " .. index .. ")" })
    end
    local merged = wt.merge(wt.repo(repo.root, repo.location), item.name, { rebase = rebase })
    close_sessions_of(repo, item.name)
    local removed = wt.remove(wt.repo(repo.root, repo.location), item.name, {})
    local others = 0
    for n in items do
        if n ~= index then
            others += 1
        end
    end
    return string.format(
        "%s; %s%s",
        merged,
        removed,
        if others > 0 then string.format("; /fanout drop removes the other %s", plural(others, "attempt")) else ""
    )
end

local function drop(run): string
    local repo = run.repo
    local removed = {}
    for n, item in attempts_on_disk(repo, run.id) do
        close_sessions_of(repo, item.name)
        local ok, e = pcall(wt.remove, repo, item.name, { force = true })
        table.insert(removed, if ok then tostring(n) else tostring(n) .. " (" .. message_of(e) .. ")")
    end
    table.sort(removed)
    pcall(h7.ui.remove, "fanout-" .. run.id)
    if #removed == 0 then
        return "fanout " .. run.id .. " has no attempts left"
    end
    return "fanout " .. run.id .. ": removed attempt" .. (if #removed == 1 then " " else "s ") .. table.concat(removed, ", ")
end

-- The run a keep/drop/stop means: this session's newest, else the newest on disk.
local function run_for(ctx, wanted: string?)
    local repo = wt.repo(ctx.cwd)
    local id = wanted or latest[ctx.session] or newest_run_on_disk(repo)
    if id == nil then
        invalid("no fanout run here; start one with /fanout <N> <task>")
    end
    if not string.match(id, "^%x+$") then
        invalid("not a fanout run id: " .. id)
    end
    local run = runs[id]
    if run == nil then
        run = { id = id, repo = repo, attempts = {}, author = ctx.session }
    end
    return run
end

----------------------------------------------------------------------------------------------
-- Starting a run

local function new_id(repo): string
    for _ = 1, 16 do
        local id = string.format("%07x", (h7.now() // 100) % 0xfffffff) .. string.format("%x", math.random(0, 15))
        if runs[id] == nil and next(attempts_on_disk(repo, id)) == nil then
            return id
        end
    end
    invalid("cannot pick a fanout id")
end

local function start(ctx, n: number, opts)
    if not h7.has("tunnel") then
        invalid("/fanout needs an h7 with AgentTunnel (h7.tunnel); update h7")
    end
    local author = ctx.session
    local info = h7.sessions.get(author)
    local repo = wt.repo(info.cwd)
    local base = opts.from
    local id = new_id(repo)
    local backends = opts.backends or { info.backend }
    local list = angles()
    local run = {
        id = id,
        repo = repo,
        author = author,
        task = opts.task,
        base = base or repo.current,
        attempts = {},
        started = h7.now(),
    }
    -- Checked before anything is made: the names, the base.
    for i = 1, n do
        wt.prepare(repo, "fanout-" .. id .. "-" .. i, { base = base })
    end
    runs[id] = run
    latest[author] = id
    local timeout = math.clamp(math.floor(tonumber(h7.settings.get("timeout_min")) or 120), 1, 240) * 60000

    local branches = {}
    for i = 1, n do
        local a = {
            index = i,
            backend = backends[(i - 1) % #backends + 1],
            angle = list[(i - 1) % #list + 1],
            status = "starting",
            name = "fanout-" .. id .. "-" .. i,
        }
        run.attempts[i] = a
        table.insert(branches, {
            name = "a" .. i,
            run = function(_cx)
                local ok, e = pcall(function()
                    local t0 = h7.now()
                    a.status = "working"
                    show(run)
                    local body, data = ask(a.session, prompt_for(opts.task, i, n, a.angle), i, timeout)
                    a.ms = h7.now() - t0
                    a.summary = summary_of(body, data)
                    a.stat = stat_of(wt.diffstat(repo, a.name))
                    a.status = "done"
                end)
                if not ok then
                    a.status = "failed"
                    a.error = message_of(e)
                end
                show(run)
                ctx.notice(string.format("fanout %s: attempt %d %s", id, i, if ok then "done" else "failed: " .. a.error))
                return a.status
            end,
        })
    end

    -- Worktrees one after another (git locks the repository), then the sessions.
    for _, a in run.attempts do
        wt.create(repo, a.name, { base = base })
        a.session = h7.sessions.create({
            backend = a.backend,
            cwd = repo.dir .. "/" .. a.name,
            labels = {
                fanout = id,
                attempt = tostring(a.index),
                worktree = a.name,
                ["worktree-repo"] = repo.id,
            },
        })
    end
    show(run)
    local sessions = {}
    for _, a in run.attempts do
        table.insert(sessions, a.session)
    end
    ctx.notice(string.format("fanout %s: %s started (sessions %s)", id, plural(n, "attempt"), table.concat(sessions, ", ")))

    run.wf = h7.workflow.run({
        name = "fanout",
        timeout = timeout,
        steps = { { name = "attempts", parallel = branches } },
        on_end = function(result)
            run.wf = nil
            if result.status ~= "done" then
                for _, a in run.attempts do
                    if a.status == "working" or a.status == "starting" then
                        a.status = tostring(result.status)
                    end
                end
            end
            show(run)
            ctx.notice(report(run))
        end,
    })
    return run
end

local function parse_start(n_text: string, rest: string)
    local n = tonumber(n_text)
    if n == nil or n % 1 ~= 0 or n < MIN_N or n > MAX_N then
        invalid(string.format("N is a whole number from %d to %d; %s", MIN_N, MAX_N, USAGE))
    end
    local opts = {}
    while true do
        local flag, after = word(rest)
        if flag == "--backends" then
            local value, tail = word(after)
            if value == nil then
                invalid("--backends needs a list, such as claude,codex")
            end
            opts.backends = {}
            for _, b in string.split(value, ",") do
                if b ~= "" then
                    table.insert(opts.backends, b)
                end
            end
            rest = tail
        elseif flag == "--from" then
            opts.from, rest = word(after)
            if opts.from == nil then
                invalid("--from needs a branch or commit")
            end
        elseif flag == "--" then
            rest = after
            break
        elseif flag ~= nil and string.match(flag, "^%-%-") then
            invalid("unknown option " .. flag .. "; " .. USAGE)
        else
            break
        end
    end
    if rest == "" then
        invalid("what should the attempts do? " .. USAGE)
    end
    opts.task = rest
    return n, opts
end

local function list_runs(ctx)
    local lines = {}
    for id, run in runs do
        if run.author == ctx.session then
            local done = 0
            for _, a in run.attempts do
                if a.status == "done" then
                    done += 1
                end
            end
            table.insert(lines, string.format(
                "%s · %s · %d/%d done%s",
                id,
                string.sub(run.task or "", 1, 60),
                done,
                #run.attempts,
                if run.wf then " · running" else ""
            ))
        end
    end
    table.sort(lines)
    ctx.notice(if #lines > 0 then table.concat(lines, "\n") else "no fanout runs from this session")
end

h7.command({
    name = "fanout",
    description = "N sessions try a task in their own worktrees; compare and keep one",
    args = {
        {
            name = "args",
            type = "rest",
            description = "<N> [--backends a,b] [--from <base>] <task>; or list, keep <n>, drop, stop",
        },
    },
}, function(args, ctx)
    local text = if type(args) == "table" then args.args or "" else tostring(args or "")
    if ctx.session == nil then
        invalid("/fanout needs a session")
    end
    local first, rest = word(text)
    if first == nil then
        invalid(USAGE)
    end
    if first == "list" then
        return list_runs(ctx)
    elseif first == "keep" then
        local n, tail = word(rest)
        if n == nil or not string.match(n, "^%d+$") then
            invalid("usage: /fanout keep <n> [--rebase]")
        end
        local flag = word(tail)
        if flag ~= nil and flag ~= "--rebase" then
            invalid("unknown option " .. flag .. "; usage: /fanout keep <n> [--rebase]")
        end
        local run = run_for(ctx, nil)
        if run.wf then
            invalid("fanout " .. run.id .. " is still running; /fanout stop first, or wait")
        end
        local index = tonumber(n)
        if attempts_on_disk(run.repo, run.id)[index] == nil then
            invalid("fanout " .. run.id .. " has no attempt " .. n)
        end
        h7.task.spawn(function()
            local ok, e = pcall(function()
                ctx.notice(keep(run, index, flag == "--rebase"))
            end)
            if not ok then
                ctx.notice("/fanout keep failed: " .. message_of(e), "error")
            end
        end)
        return
    elseif first == "drop" then
        local run = run_for(ctx, nil)
        if run.wf then
            invalid("fanout " .. run.id .. " is still running; /fanout stop first")
        end
        h7.task.spawn(function()
            ctx.notice(drop(run))
        end)
        return
    elseif first == "stop" then
        local id = latest[ctx.session]
        local run = id and runs[id]
        if not run or not run.wf then
            ctx.notice("no fanout is running for this session")
            return
        end
        run.wf.cancel()
        for _, a in run.attempts do
            local ok, s = pcall(h7.sessions.get, a.session)
            if ok and s.state == "running" then
                pcall(h7.sessions.interrupt, a.session)
            end
        end
        ctx.notice("fanout " .. run.id .. " stopped; /fanout keep <n> or /fanout drop")
        return
    end
    local n, opts = parse_start(first, rest)
    local id = latest[ctx.session]
    if id and runs[id] and runs[id].wf then
        invalid("a fanout is already running for this session; /fanout stop ends it")
    end
    wt.repo(ctx.cwd) -- not a repository: an error of the command itself
    h7.task.spawn(function()
        local ok, e = pcall(start, ctx, n, opts)
        if not ok then
            ctx.notice("/fanout failed: " .. message_of(e), "error")
        end
    end, { timeout = 10 * 60000 })
end)
