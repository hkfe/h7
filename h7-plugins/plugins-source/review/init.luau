-- review: a second session reviews the current change; with --loop the findings go back to the
-- session that made the change until the reviewer approves.
--
-- Transport: AgentTunnel, inside one h7.workflow per review. `ask` asks the reviewer and
-- `handback` asks the author to fix the findings; both are h7.tunnel.ask, answered by the agent's
-- h7_reply or, if it forgets, by H7's auto-reply when its turn ends, so no answer is lost. The
-- outcome of every review (approved, changes, no verdict, stopped) is told to the author too.

local verdict = require("lib/verdict")

local MAX_ROUNDS = 10
-- The longest one tunnel ask may wait.
local ASK_MAX_MS = 1800000
local MAX_PANELS = 4
local USAGE = "usage: /review [--base <ref>] [--backend <name>] [--loop [N]] [<focus>] | /review stop | /review send | /review reset"

h7.setting("backend", {
    type = "string",
    default = "",
    description = "Backend of the reviewer (\"\" = the same as the session under review)",
})
h7.setting("instructions", {
    type = "string",
    default = "",
    description = "What the reviewer looks for (\"\" = correctness, then tests, then style)",
})
h7.setting("rounds", {
    type = "number",
    default = 3,
    description = "Most review rounds of /review --loop without a number (1 to 10)",
})
h7.setting("max_diff_kb", {
    type = "number",
    default = 32,
    description = "Most KiB of diff sent to the reviewer; it reads the rest itself",
})
h7.setting("timeout_min", {
    type = "number",
    default = 60,
    description = "Most minutes one /review (all its rounds) may take",
})

local reviews = {}   -- author session -> the review running or last finished
local reviewers = {} -- reviewer session -> author session
local panels = {}    -- panel ids, oldest first

local function invalid(message: string): never
    error({ code = "invalid_argument", message = message }, 0)
end

local function fail(message: string): never
    error({ code = "failed", message = message }, 0)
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

----------------------------------------------------------------------------------------------
-- git

local function run(cwd: string, args: { string })
    local ok, r = pcall(h7.exec, "git", args, { cwd = cwd, timeout = 60000 })
    if not ok then
        fail("cannot run git: " .. message_of(r))
    end
    if r.timed_out then
        fail("git " .. args[1] .. " timed out")
    end
    return r
end

local function git(cwd: string, args: { string }): string
    local r = run(cwd, args)
    if r.code ~= 0 then
        local why = string.match(r.stderr, "^%s*([^\r\n]+)") or ("exit " .. tostring(r.code))
        fail("git " .. args[1] .. ": " .. why)
    end
    return (string.gsub(r.stdout, "%s+$", ""))
end

local function ok_out(cwd: string, args: { string }): string?
    local r = run(cwd, args)
    if r.code ~= 0 then
        return nil
    end
    local out = string.gsub(r.stdout, "%s+$", "")
    return if out ~= "" then out else nil
end

local function check_ref(cwd: string, ref: string): string
    if ref == "" or string.match(ref, "^%-") or string.find(ref, "%s") then
        invalid("not a valid base: " .. ref)
    end
    if not ok_out(cwd, { "rev-parse", "--verify", "--quiet", "--end-of-options", ref .. "^{commit}" }) then
        invalid("no commit named " .. ref)
    end
    return ref
end

-- The branch work is usually merged into: origin's HEAD, else main or master.
local function default_branch(top: string): string?
    local remote = ok_out(top, { "symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD" })
    if remote then
        return remote
    end
    for _, name in { "main", "master" } do
        if ok_out(top, { "rev-parse", "--verify", "--quiet", "refs/heads/" .. name }) then
            return name
        end
    end
    return nil
end

-- What to review: `{ top, from, range, diff, untracked, fingerprint }`. Without a base it is the
-- work since the branch left the default branch, uncommitted changes included; on the default
-- branch itself, the uncommitted changes.
local function collect(cwd: string, base: string?, max_bytes: number)
    local top = ok_out(cwd, { "rev-parse", "--show-toplevel" })
    if not top then
        invalid("not a git repository: " .. cwd)
    end
    local head = ok_out(top, { "rev-parse", "--verify", "--quiet", "HEAD" })
    if not head then
        invalid("the repository has no commit yet")
    end
    local from, range = head, "the uncommitted changes (`git diff HEAD`)"
    local against = base or default_branch(top)
    if against then
        local current = ok_out(top, { "symbolic-ref", "--quiet", "--short", "HEAD" })
        local short = string.gsub(against, "^origin/", "")
        if base or current ~= short then
            local fork = ok_out(top, { "merge-base", "--end-of-options", against, "HEAD" })
            if fork and fork ~= head then
                from = fork
                range = string.format(
                    "everything since this branch left %s, uncommitted changes included (`git diff %s`)",
                    against,
                    string.sub(fork, 1, 12)
                )
            elseif base then
                from = ok_out(top, { "rev-parse", "--verify", "--quiet", "--end-of-options", base .. "^{commit}" }) or head
                range = string.format("the working tree against %s (`git diff %s`)", base, base)
            end
        end
    end
    local diff = git(top, { "-c", "core.quotepath=off", "diff", "--no-color", "--no-ext-diff", "--end-of-options", from, "--" })
    local untracked = {}
    local others = ok_out(top, { "-c", "core.quotepath=off", "ls-files", "--others", "--exclude-standard" })
    if others then
        for _, path in string.split(others, "\n") do
            if #untracked < 50 and path ~= "" then
                table.insert(untracked, (string.gsub(path, "\r$", "")))
            end
        end
    end
    if diff == "" and #untracked == 0 then
        invalid("nothing to review: no changes in " .. range)
    end
    local fingerprint = diff .. "\0" .. table.concat(untracked, "\0")
    if #diff > max_bytes then
        diff = string.sub(diff, 1, max_bytes)
            .. string.format("\n[diff cut at %d KiB; run `git diff %s` for the rest]", max_bytes // 1024, string.sub(from, 1, 12))
    end
    return { top = top, from = from, range = range, diff = diff, untracked = untracked, fingerprint = fingerprint }
end

----------------------------------------------------------------------------------------------
-- AgentTunnel

local function need_tunnel()
    if not h7.has("tunnel") then
        fail("/review needs an h7 with AgentTunnel (h7.tunnel); update h7")
    end
end

-- A reply that comes after its ask stopped waiting (a timeout, /review stop) lands in this
-- plugin's inbox. Reading it keeps the inbox from filling up.
if h7.has("tunnel") then
    h7.tunnel.on(function(_msg) end)
end

local function subject(text: string): string
    return string.sub(text, 1, 120)
end

-- ask: the reviewer's answer to one round, as `(body, data)`.
local function ask(reviewer: string, prompt: string, round: number, timeout: number): (string, any)
    local ok, reply = pcall(h7.tunnel.ask, "session:" .. reviewer, prompt, {
        subject = subject(string.format("review, round %d", round)),
        timeout = math.min(timeout, ASK_MAX_MS),
    })
    if not ok then
        fail(string.format("the reviewer (session %s) did not answer: %s", reviewer, message_of(reply)))
    end
    if type(reply.data) == "table" and reply.data.error then
        fail(string.format("the reviewer's turn failed: %s", reply.body))
    end
    return reply.body, reply.data
end

-- handback: the findings go to the author as an ask; its answer (what it fixed) comes when it is
-- done, at the latest when its turn ends. A fix longer than one ask may wait is waited for.
local function handback(author: string, text: string, round: number, timeout: number): string?
    local ok, reply = pcall(h7.tunnel.ask, "session:" .. author, text, {
        subject = subject(string.format("review findings, round %d", round)),
        timeout = math.min(timeout, ASK_MAX_MS),
    })
    if ok then
        return reply.body
    end
    if type(reply) == "table" and reply.code == "timeout" and timeout > ASK_MAX_MS then
        h7.sessions.wait(author, { ["until"] = "idle", timeout = timeout - ASK_MAX_MS })
        return nil
    end
    fail(string.format("the findings could not reach session %s: %s", author, message_of(reply)))
end

-- What the author is told when a review ends, and whether it starts a turn: only an approval
-- after the author fixed findings does (it is waiting for the outcome); the rest goes to its
-- inbox, read at its next turn.
local function outcome(review, why: string): (string, boolean)
    local result, round = review.result, review.round
    if why == "approve" then
        if round > 1 then
            return string.format("Review round %d: the reviewer approved your fixes. The review is over; nothing more to change for it.", round), true
        end
        return string.format("Review: the reviewer (session %s) approved the change.", review.reviewer), false
    elseif why == "unchanged" then
        return string.format("Review: the loop stopped after round %d, because nothing changed since the findings.", round), false
    elseif why == "round limit" or why == "changes" then
        local lines = {
            if why == "round limit"
                then string.format("Review: the loop stopped after %s with changes still requested. Do not act on these unless the user asks:", plural(round, "round"))
                else string.format("Review round %d: the reviewer asks for changes. The user decides what to fix; do not act on these unless asked:", round),
        }
        for _, f in result.findings do
            table.insert(lines, "- " .. verdict.line(f))
        end
        if #result.findings == 0 then
            table.insert(lines, review.reply)
        end
        return table.concat(lines, "\n"), false
    end
    return string.format("Review round %d: the reviewer (session %s) gave no clear verdict.", round, review.reviewer), false
end

local function tell(author: string, review, why: string, ctx)
    local text, wake = outcome(review, why)
    local findings = {}
    for _, f in review.result.findings do
        table.insert(findings, verdict.line(f))
    end
    local ok, e = pcall(h7.tunnel.send, "session:" .. author, text, {
        subject = subject("review: " .. why),
        deliver = if wake then "turn" else "inbox",
        data = { verdict = review.result.verdict or "unclear", round = review.round, findings = findings },
    })
    if not ok then
        ctx.notice("review: could not tell the agent the outcome: " .. message_of(e), "warn")
    end
end

----------------------------------------------------------------------------------------------
-- Sessions

local function live(id: string?): boolean
    if id == nil then
        return false
    end
    local ok, info = pcall(h7.sessions.get, id)
    return ok and info.state ~= "exited"
end

-- The author's reviewer on `backend`, reused while it lives so it keeps the earlier rounds in
-- mind; a new one runs in the backend's default (asking) mode.
local function reviewer_for(author: string, info, backend: string): string
    for _, s in h7.sessions.list() do
        local labels = s.labels or {}
        if labels.role == "reviewer" and labels["review-of"] == author and s.backend == backend and s.state ~= "exited" then
            return s.id
        end
    end
    return h7.sessions.create({
        backend = backend,
        cwd = info.cwd,
        labels = { role = "reviewer", ["review-of"] = author },
    })
end

----------------------------------------------------------------------------------------------
-- Showing results

local function panel_id(author: string): string
    return "review-" .. string.sub(string.gsub(author, "[^%w]", ""), 1, 16)
end

local function show(author: string, review)
    local result = review.result
    local items = {}
    for i, f in result.findings do
        table.insert(items, { id = tostring(i), text = verdict.line(f) })
    end
    local state = if result.verdict == "approve" then "approved"
        elseif result.verdict == "changes" then "changes"
        else "no verdict"
    local id = panel_id(author)
    local ok = pcall(h7.ui.panel, {
        id = id,
        region = "sidebar",
        title = string.format("Review %d · %s · %s", review.round, state, plural(#result.findings, "finding")),
        session = author,
        width = 48,
        widget = { type = "list", items = items, empty = if result.verdict == "approve" then "approved" else "no findings" },
        on_submit = function(item, cx)
            local index = tonumber(if type(item) == "table" then item.id else item)
            local f = index and result.findings[index]
            if f then
                cx.send("From the review plugin, a finding to fix: " .. verdict.line(f))
            end
        end,
    })
    if ok and not table.find(panels, id) then
        table.insert(panels, id)
        while #panels > MAX_PANELS do
            pcall(h7.ui.remove, table.remove(panels, 1))
        end
    end
end

local function headline(review): string
    local result = review.result
    if result.verdict == "approve" then
        return string.format("review: approved (round %d)", review.round)
    elseif result.verdict == "changes" then
        local lines = { string.format("review: changes requested, %s (round %d)", plural(#result.findings, "finding"), review.round) }
        for i, f in result.findings do
            if i > 5 then
                table.insert(lines, string.format("  … %d more in the panel", #result.findings - 5))
                break
            end
            table.insert(lines, "  " .. verdict.line(f))
        end
        return table.concat(lines, "\n")
    end
    return string.format("review: the reviewer gave no verdict (round %d); its reply is in session %s", review.round, review.reviewer)
end

----------------------------------------------------------------------------------------------
-- The review

local function start(author: string, ctx, opts)
    need_tunnel()
    local info = h7.sessions.get(author)
    local max_kb = math.clamp(math.floor(tonumber(h7.settings.get("max_diff_kb")) or 32), 4, 512)
    -- Checked now, so a bad base or a clean tree is an error of the command itself.
    collect(info.cwd, opts.base, max_kb * 1024)
    local setting = h7.settings.get("backend")
    local backend = opts.backend or (if type(setting) == "string" and setting ~= "" then setting else info.backend)
    local instructions = h7.settings.get("instructions")
    if type(instructions) ~= "string" or instructions == "" then
        instructions = nil
    end
    local reviewer = reviewer_for(author, info, backend)
    local review = {
        reviewer = reviewer,
        round = 0,
        status = "reviewing",
        result = { findings = {} },
        reply = "",
        ctx = ctx,
        loop = opts.loop,
    }
    reviews[author] = review
    reviewers[reviewer] = author
    h7.status_changed()
    local timeout = math.clamp(math.floor(tonumber(h7.settings.get("timeout_min")) or 60), 1, 240) * 60000

    review.wf = h7.workflow.run({
        name = "review",
        timeout = timeout,
        steps = {
            {
                name = "rounds",
                run = function(_cx)
                    local last, answer
                    -- Ends the rounds: the author hears the outcome before the user does.
                    local function finish(why: string): string
                        tell(author, review, why, ctx)
                        return why
                    end
                    while true do
                        local change = collect(info.cwd, opts.base, max_kb * 1024)
                        if last and change.fingerprint == last then
                            return finish("unchanged")
                        end
                        last = change.fingerprint
                        review.round += 1
                        review.status = "reviewing"
                        h7.status_changed()
                        local prompt = verdict.prompt({
                            range = change.range,
                            diff = change.diff,
                            untracked = change.untracked,
                            instructions = instructions,
                            focus = opts.focus,
                            round = review.round,
                            answer = answer,
                        })
                        local data
                        review.reply, data = ask(reviewer, prompt, review.round, timeout)
                        review.result = verdict.parse(review.reply, data)
                        review.status = review.result.verdict or "unclear"
                        show(author, review)
                        h7.status_changed()
                        ctx.notice(headline(review))
                        if review.result.verdict ~= "changes" or not opts.loop then
                            return finish(review.status)
                        end
                        if review.round >= opts.loop then
                            return finish("round limit")
                        end
                        answer = handback(author, verdict.handback(review.result, review.reply, review.round, false), review.round, timeout)
                    end
                end,
            },
        },
        on_end = function(result)
            if reviews[author] ~= review then
                return
            end
            if result.status == "done" then
                local why = result.output
                if why == "unchanged" then
                    review.status = "unchanged"
                    ctx.notice("review: the author changed nothing after the findings; stopped after round " .. review.round, "warn")
                elseif why == "round limit" then
                    ctx.notice(string.format("review: still changes requested after %s; stopped", plural(review.round, "round")), "warn")
                elseif opts.loop and why == "approve" and review.round > 1 then
                    ctx.notice(string.format("review: approved after %s", plural(review.round, "round")))
                end
            elseif result.status == "cancelled" then
                review.status = "stopped"
            else
                review.status = "failed"
                ctx.notice("review " .. tostring(result.status) .. ": " .. message_of(result.error), "error")
            end
            review.wf = nil
            h7.status_changed()
        end,
    })
    return review
end

local function parse_options(text: string)
    local opts, rest = {}, text
    while true do
        local flag, after = word(rest)
        if flag == "--base" then
            opts.base, rest = word(after)
            if opts.base == nil then
                invalid("--base needs a branch or commit")
            end
        elseif flag == "--backend" then
            opts.backend, rest = word(after)
            if opts.backend == nil then
                invalid("--backend needs a backend name")
            end
        elseif flag == "--loop" then
            local n, tail = word(after)
            if n and string.match(n, "^%d+$") then
                opts.loop, rest = tonumber(n), tail
                if opts.loop < 1 or opts.loop > MAX_ROUNDS then
                    invalid("--loop takes 1 to " .. MAX_ROUNDS .. " rounds")
                end
            else
                local rounds = math.floor(tonumber(h7.settings.get("rounds")) or 3)
                opts.loop, rest = math.clamp(rounds, 1, MAX_ROUNDS), after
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
    opts.focus = if rest ~= "" then rest else nil
    return opts
end

local function stop(author: string, ctx)
    local review = reviews[author]
    if not review or not review.wf then
        ctx.notice("no review is running for this session")
        return
    end
    review.wf.cancel()
    if live(review.reviewer) and h7.sessions.get(review.reviewer).state == "running" then
        pcall(h7.sessions.interrupt, review.reviewer)
    end
    ctx.notice("review stopped")
end

local function send(author: string, ctx)
    local review = reviews[author]
    if not review or review.result.verdict ~= "changes" then
        invalid("no findings to send: run /review first")
    end
    if review.wf then
        invalid("a review is running; its findings go to the agent with --loop")
    end
    need_tunnel()
    local text = verdict.handback(review.result, review.reply, review.round, true)
    h7.tunnel.send("session:" .. author, text, { subject = subject(string.format("review findings, round %d", review.round)) })
    local n = #review.result.findings
    ctx.notice(if n > 0 then "sent " .. plural(n, "finding") .. " to the agent" else "sent the review to the agent")
end

local function reset(author: string, ctx)
    local review = reviews[author]
    if review and review.wf then
        invalid("a review is running; /review stop first")
    end
    local closed = 0
    for _, s in h7.sessions.list() do
        local labels = s.labels or {}
        if labels.role == "reviewer" and labels["review-of"] == author and s.state ~= "exited" then
            if pcall(h7.sessions.close, s.id) then
                closed += 1
            end
            reviewers[s.id] = nil
        end
    end
    reviews[author] = nil
    pcall(h7.ui.remove, panel_id(author))
    h7.status_changed()
    ctx.notice("closed " .. plural(closed, "reviewer session"))
end

h7.command({
    name = "review",
    description = "A second session reviews the change; --loop hands findings back until approved",
    args = {
        {
            name = "args",
            type = "rest",
            optional = true,
            description = "--base <ref>, --backend <name>, --loop [N], a focus; or stop, send, reset",
            complete = function(prefix)
                local out = {}
                for _, word_ in { "stop", "send", "reset", "--loop", "--base", "--backend" } do
                    if string.sub(word_, 1, #prefix) == prefix then
                        table.insert(out, word_)
                    end
                end
                return out
            end,
        },
    },
}, function(args, ctx)
    local text = if type(args) == "table" then args.args or "" else tostring(args or "")
    local author = ctx.session
    if author == nil then
        invalid("/review needs a session")
    end
    if reviewers[author] then
        invalid("this is a reviewer session; run /review in the session under review")
    end
    local first, rest = word(text)
    if first == "stop" and rest == "" then
        return stop(author, ctx)
    elseif first == "send" and rest == "" then
        return send(author, ctx)
    elseif first == "reset" and rest == "" then
        return reset(author, ctx)
    end
    local running = reviews[author]
    if running and running.wf then
        invalid("a review is already running for this session; /review stop ends it")
    end
    local opts = parse_options(text)
    if opts.base then
        check_ref(h7.sessions.get(author).cwd, opts.base)
    end
    local review = start(author, ctx, opts)
    ctx.notice(string.format(
        "review: session %s is reviewing%s",
        review.reviewer,
        if opts.loop then string.format(" (up to %s, findings go back to this session)", plural(opts.loop, "round")) else ""
    ))
end)

-- A reviewer that wants to run a tool waits for the user in its own session: say so where the
-- user is looking.
h7.on("approval_requested", function(event, hctx)
    local author = reviewers[hctx.session]
    local review = author and reviews[author]
    if review and review.wf then
        review.ctx.notice(string.format(
            "review: the reviewer (session %s) asks to use %s; switch to it to answer",
            hctx.session,
            tostring(event.tool)
        ), "warn")
    end
    return nil
end)

h7.status(function(ctx)
    local review = reviews[ctx.session]
    if not review then
        return nil
    end
    if review.status == "reviewing" then
        return if review.round > 1 then "review " .. review.round .. "…" else "reviewing…"
    elseif review.status == "approve" then
        return "review ✓"
    elseif review.status == "changes" or review.status == "round limit" or review.status == "unchanged" then
        return "review ✗ " .. #review.result.findings
    elseif review.status == "unclear" then
        return "review ?"
    end
    return nil
end)
