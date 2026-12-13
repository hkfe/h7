-- /dispatch <what's wrong>: files the problem as an issue on hkfe/h7 (with scrubbed debug info),
-- then has one agent session fix it in a fresh worktree and open a PR, a second session review
-- the PR, and merges it (rebase) once the review approves and CI is green.
--
-- Everything after the command runs in an h7.task, so the window is never blocked and several
-- dispatches can run at once. The sessions run in the backend's default (asking) mode: you
-- approve what they do in your H7 window. Settings: h7 config get plugins.dispatch

local scrubber = require("scrub")
local selftest = require("test")

local REPO = "hkfe/h7"
local BASE = "staging"
local LABEL = "dispatch"
local TASK_TIMEOUT = 4 * 3600 * 1000 -- the most an h7.task may run
local WAIT_SLICE = 600000 -- the most one h7.sessions.wait may wait

-- A broken scrubber must never file an issue: refuse to load.
do
    local failures, count = selftest(scrubber.scrub)
    if #failures > 0 then
        error("dispatch: scrubber self-test failed (" .. #failures .. " of " .. count .. " cases):\n"
            .. table.concat(failures, "\n"))
    end
end

h7.setting("dry_run", {
    type = "boolean",
    default = false,
    description = "Print the commands that change GitHub (issue, label, merge) instead of running them; pretend reviews and CI",
})
h7.setting("fix", {
    type = "boolean",
    default = true,
    description = "After filing the issue, start the fix, review and merge sessions (false: only file it)",
})
h7.setting("checkout", {
    type = "string",
    default = "",
    description = "Path of a local clone of hkfe/h7 (empty: <H7_HOME>/dispatch/h7, cloned on first use)",
})
h7.setting("backend", {
    type = "string",
    default = "claude",
    description = "Backend of the fix and review sessions",
})
h7.setting("max_rounds", {
    type = "number",
    default = 3,
    description = "Review or CI rounds sent back to the fix session before giving up",
})
h7.setting("ci_timeout_min", {
    type = "number",
    default = 90,
    description = "Minutes to wait for CI on each round",
})
h7.setting("dry_run_verdicts", {
    type = "string",
    default = "CHANGES,APPROVE",
    description = "Dry run only: the review verdicts to pretend, in order, when the reviewer gives none",
})

-- Paths --------------------------------------------------------------------

local PLUGIN_DIR = (string.gsub(h7.plugin.dir, "[\\/]+$", ""))
local SEP = if string.find(PLUGIN_DIR, "\\", 1, true) then "\\" else "/"
local H7_HOME = string.match(PLUGIN_DIR, "^(.*)[\\/]plugins[\\/][^\\/]+$") or PLUGIN_DIR
local function join(...)
    return table.concat({ ... }, SEP)
end
local DISPATCH_DIR = join(H7_HOME, "dispatch")

local USER_HOME = string.match(PLUGIN_DIR, "^(%a:[\\/][Uu][Ss][Ee][Rr][Ss][\\/][^\\/]+)")
    or string.match(PLUGIN_DIR, "^(/home/[^/]+)")
    or string.match(PLUGIN_DIR, "^(/Users/[^/]+)")
local USER_NAME = USER_HOME and string.match(USER_HOME, "([^\\/]+)$")

local function os_name()
    if SEP == "\\" then
        return "windows"
    elseif USER_HOME and string.find(USER_HOME, "^/Users/") then
        return "macos"
    elseif USER_HOME and string.find(USER_HOME, "^/home/") then
        return "linux"
    end
    return "unix"
end

-- Small helpers ------------------------------------------------------------

local function trim(s)
    return (string.gsub(s or "", "^%s+", ""):gsub("%s+$", ""))
end

local function message(e)
    if type(e) == "table" then
        return tostring(e.message or e.error and message(e.error) or e.code or "error")
    end
    return tostring(e)
end

local function clip(s, n)
    s = s or ""
    if #s <= n then
        return s
    end
    return string.sub(s, 1, n) .. "\n…(cut)"
end

local function tail(s, lines)
    local all = string.split(s or "", "\n")
    if #all <= lines then
        return s
    end
    return "…\n" .. table.concat(all, "\n", #all - lines + 1)
end

-- At most `n` characters (not bytes), with … when cut.
local function chars(s, n)
    local len = utf8.len(s)
    if not len or len <= n then
        return s
    end
    return string.sub(s, 1, utf8.offset(s, n) - 1) .. "…"
end

local function quote(a)
    if a == "" or string.find(a, "[%s\"'`$]") then
        return "\"" .. string.gsub(a, "\"", "\\\"") .. "\""
    end
    return a
end

local function cmdline(prog, args)
    local parts = { prog }
    for _, a in ipairs(args) do
        table.insert(parts, quote(a))
    end
    return table.concat(parts, " ")
end

-- Jobs and their panel -----------------------------------------------------

local jobs = {} -- in order of creation
local by_key = {}
local dry_count = 0
local panel_open = false
local STYLE = {
    filing = "warn", preparing = "warn", fixing = "accent", reviewing = "accent", ci = "accent",
    merging = "accent", merged = "ok", filed = "ok", stopped = "error", cancelled = "dim",
}
local TERMINAL = { merged = true, filed = true, stopped = true, cancelled = true }

local function widget()
    local items = {}
    for i = #jobs, 1, -1 do
        local job = jobs[i]
        local name = if job.number then "#" .. job.number else job.key
        table.insert(items, {
            id = job.key,
            text = { { text = name, style = "title" }, " " .. chars(job.title, 40) },
            hint = { text = job.state .. (if job.round > 0 then " r" .. job.round else ""), style = STYLE[job.state] or "text" },
        })
    end
    return { type = "list", items = items, empty = "no dispatches" }
end

local function render()
    if not panel_open then
        if #jobs == 0 then
            return
        end
        local ok, e = pcall(h7.ui.panel, {
            id = "dispatch",
            region = "sidebar",
            title = "Dispatch",
            width = 36,
            widget = widget(),
            on_submit = function(key, ctx)
                local job = by_key[key]
                local target = job and (job.fix_session or job.review_session)
                if target then
                    ctx.switch_session(target)
                end
            end,
        })
        panel_open = ok
        if not ok then
            h7.log.warn("dispatch: panel: " .. message(e))
        end
        return
    end
    pcall(h7.ui.update, "dispatch", widget())
end

local function say(job, text, level)
    h7.log.info("dispatch " .. job.key .. ": " .. text)
    pcall(job.notice, text, level)
end

-- A notice in the session /dispatch was typed in, and a toast in every window.
local function announce(job, text, level)
    say(job, text, level)
    pcall(h7.ui.notify, chars(text, 190), { level = level or "info" })
end

local function set_state(job, state)
    job.state = state
    render()
end

local function check_cancel(job)
    if job.cancelled then
        error({ code = "cancelled", message = "cancelled" }, 0)
    end
end

-- Programs -----------------------------------------------------------------

-- Runs a program; raises unless it exits 0 (or opts.allow_fail).
local function run(prog, args, opts)
    opts = opts or {}
    local res = h7.exec(prog, args, { cwd = opts.cwd, timeout = opts.timeout or 120000, stdin = opts.stdin })
    if res.code ~= 0 and not opts.allow_fail then
        local why = if res.timed_out then "timed out" else "exit " .. tostring(res.code)
        error({ code = "failed", message = cmdline(prog, args) .. ": " .. why .. ": " .. clip(trim(res.stderr ~= "" and res.stderr or res.stdout), 800) }, 0)
    end
    return res
end

-- Runs a program that changes something on GitHub; in a dry run only shows it.
local function act(job, prog, args, opts)
    if job.dry then
        local extra = if opts and opts.stdin then " (stdin: " .. #opts.stdin .. " bytes)" else ""
        say(job, "dry run: " .. cmdline(prog, args) .. extra)
        return { code = 0, stdout = opts and opts.dry_stdout or "", stderr = "", dry = true }
    end
    return run(prog, args, opts)
end

-- Debug info ---------------------------------------------------------------

local function recent_notices(session)
    local out = {}
    local ok, info = pcall(h7.sessions.get, session)
    if not ok then
        return out
    end
    local from = math.max(0, (info.last_seq or 0) - 500)
    local ok2, entries = pcall(h7.sessions.history, session, from, 500)
    if not ok2 then
        return out
    end
    for _, entry in ipairs(entries) do
        local e = entry.event
        local line
        if e.type == "notice" then
            line = "[" .. tostring(e.level) .. "] " .. tostring(e.text)
        elseif e.type == "backend_error" then
            line = "[backend error] " .. tostring(e.message)
        elseif e.type == "turn_completed" and e.is_error then
            line = "[turn error] " .. tostring(e.result or "")
        end
        -- This plugin's own lines are not debug info.
        if line and not string.find(line, "] [" .. h7.plugin.name .. "] ", 1, true) then
            table.insert(out, chars((string.gsub(line, "%s+", " ")), 300))
        end
    end
    while #out > 20 do
        table.remove(out, 1)
    end
    return out
end

local function first_line(res)
    return trim(string.match(res and res.stdout or "", "^[^\n]*") or "")
end

local function repo_roots(job, ctx)
    local roots = {}
    if ctx.cwd then
        local top = h7.exec("git", { "-C", ctx.cwd, "rev-parse", "--show-toplevel" }, { timeout = 10000 })
        local origin = h7.exec("git", { "-C", ctx.cwd, "remote", "get-url", "origin" }, { timeout = 10000 })
        if top.code == 0 and origin.code == 0 and string.find(origin.stdout, REPO, 1, true) then
            table.insert(roots, trim(top.stdout))
        end
    end
    if job.checkout then
        table.insert(roots, job.checkout)
    end
    table.insert(roots, DISPATCH_DIR)
    return roots
end

local function debug_info(job, ctx)
    local git = h7.exec("git", { "version", "--build-options" }, { timeout = 10000 })
    local gh = h7.exec("gh", { "--version" }, { timeout = 10000 })
    local arch = string.match(git.stdout or "", "cpu:%s*([%w_%-]+)") or "unknown"
    local backend = if type(ctx.backend) == "table" then ctx.backend.name else ctx.backend
    local lines = {
        "- h7 version: unknown (not exposed to plugins)",
        "- os / arch: " .. os_name() .. " / " .. arch,
        "- backend: " .. tostring(backend or "unknown"),
        "- model: " .. tostring(ctx.model or "default"),
        "- permission mode: " .. tostring(ctx.mode or "default"),
        "- session: " .. tostring(ctx.session),
        "- git: " .. first_line(git),
        "- gh: " .. first_line(gh),
    }
    local notices = recent_notices(ctx.session)
    local text = table.concat(lines, "\n")
    if #notices > 0 then
        local body = string.gsub(table.concat(notices, "\n"), "```", "'''")
        text = text .. "\n\n<details><summary>Last " .. #notices .. " notices and errors of the session</summary>\n\n```\n"
            .. body .. "\n```\n\n</details>"
    end
    return text
end

-- The issue ----------------------------------------------------------------

local label_known = nil -- nil: not checked yet

local function ensure_label(job)
    if label_known ~= nil then
        return label_known
    end
    local res = run("gh", { "label", "list", "--repo", REPO, "--search", LABEL, "--json", "name", "--limit", "100" }, { allow_fail = true })
    local ok, list = pcall(h7.json.decode, res.stdout ~= "" and res.stdout or "[]")
    if ok then
        for _, l in ipairs(list) do
            if l.name == LABEL then
                label_known = true
                return true
            end
        end
    end
    local made = act(job, "gh", { "label", "create", LABEL, "--repo", REPO, "--color", "5319e7",
        "--description", "Filed by the /dispatch plugin" }, { allow_fail = true })
    if made.dry then
        return true -- not remembered: a later real run checks again
    end
    label_known = made.code == 0
    return label_known
end

local function file_issue(job, ctx)
    set_state(job, "filing")
    local env = { home = USER_HOME, user = USER_NAME, repos = repo_roots(job, ctx) }
    local text = scrubber.scrub(job.text, env)
    local title = trim(string.match(text, "^[^\n]*") or "")
    if title == "" then
        title = "dispatch"
    end
    title = chars(title, 72)
    job.title = title
    local body = text .. "\n\n## Debug info\n\n" .. scrubber.scrub(debug_info(job, ctx), env)
        .. "\n\n_Filed with the /dispatch plugin._\n"
    job.issue_text = text
    local args = { "issue", "create", "--repo", REPO, "--title", title, "--body-file", "-" }
    if ensure_label(job) then
        table.insert(args, "--label")
        table.insert(args, LABEL)
    end
    if job.dry then
        say(job, "dry run: issue body:\n" .. body)
    end
    local res = act(job, "gh", args, { stdin = body, timeout = 60000 })
    if job.dry then
        job.url = "(dry run)"
        return
    end
    local url = string.match(res.stdout, "https://%S+/issues/%d+")
    local number = url and string.match(url, "/issues/(%d+)$")
    if not number then
        error({ code = "failed", message = "gh issue create gave no issue URL: " .. clip(res.stdout .. res.stderr, 300) }, 0)
    end
    job.number = number
    job.key = number
    job.url = url
    by_key[number] = job
    render()
    announce(job, "dispatched #" .. number .. " " .. url)
end

-- The worktree -------------------------------------------------------------

local cloning = false

local function is_repo(path)
    local res = h7.exec("git", { "-C", path, "rev-parse", "--is-inside-work-tree" }, { timeout = 20000 })
    return res.code == 0
end

local function ensure_checkout(job)
    local configured = trim(h7.settings.get("checkout"))
    local path = if configured ~= "" then configured else join(DISPATCH_DIR, "h7")
    while cloning do
        h7.sleep(1000)
    end
    if not is_repo(path) then
        if configured ~= "" then
            error({ code = "failed", message = "checkout " .. path .. " is not a git repository" }, 0)
        end
        cloning = true
        say(job, "cloning " .. REPO .. " into " .. path)
        local ok, e = pcall(run, "gh", { "repo", "clone", REPO, path }, { timeout = 600000 })
        cloning = false
        if not ok then
            error(e, 0)
        end
    end
    job.checkout = path
    return path
end

local function make_worktree(job)
    set_state(job, "preparing")
    local checkout = ensure_checkout(job)
    run("git", { "-C", checkout, "fetch", "origin", BASE }, { timeout = 300000 })
    local wt = join(DISPATCH_DIR, "worktrees", job.key)
    if is_repo(wt) then
        error({ code = "failed", message = "worktree " .. wt .. " already exists; remove it first" }, 0)
    end
    job.branch = "dispatch/" .. job.key
    run("git", { "-C", checkout, "worktree", "add", "-B", job.branch, wt, "origin/" .. BASE }, { timeout = 120000 })
    job.worktree = wt
    say(job, "worktree " .. wt .. " on " .. job.branch .. " from origin/" .. BASE)
end

local function remove_worktree(job)
    if not job.worktree then
        return
    end
    run("git", { "-C", job.checkout, "worktree", "remove", "--force", job.worktree }, { allow_fail = true, timeout = 60000 })
    run("git", { "-C", job.checkout, "worktree", "prune" }, { allow_fail = true })
    run("git", { "-C", job.checkout, "branch", "-D", job.branch }, { allow_fail = true })
    say(job, "removed worktree " .. job.worktree)
    job.worktree = nil
end

-- Sessions -----------------------------------------------------------------

-- Sessions run in bypass when the owner granted it in config.toml
-- ([plugins.dispatch] allow_modes = ["bypassPermissions"]); otherwise H7 refuses
-- and they run in the default mode, asking in the owner's window.
local BYPASS = "bypassPermissions"

local function new_session(job, role)
    local opts = {
        backend = job.backend,
        cwd = job.worktree,
        labels = { role = role, dispatch = job.key },
        permission_mode = BYPASS,
    }
    local ok, id = pcall(h7.sessions.create, opts)
    if ok then
        job.unattended = true
        return id
    end
    opts.permission_mode = nil
    job.unattended = false
    if not job.warned_bypass then
        job.warned_bypass = true
        say(job, 'dispatch: add allow_modes = ["bypassPermissions"] under [plugins.dispatch] in config.toml to run unattended', "warn")
    end
    return h7.sessions.create(opts)
end

-- Sends `text` and waits, as long as it takes, for that turn to end. Returns its final text.
local function ask(job, session, text)
    check_cancel(job)
    local turn = h7.sessions.send(session, text)
    while true do
        check_cancel(job)
        local ok, r = pcall(h7.sessions.wait, session, { turn = turn, timeout = WAIT_SLICE })
        if ok then
            if r.turn ~= nil then
                return r.result or "", r.is_error
            end
            if r.state == "exited" then
                error({ code = "failed", message = "session " .. session .. " exited" }, 0)
            end
        elseif not (type(r) == "table" and r.code == "timeout") then
            error(r, 0)
        end
    end
end

local RULES = [[
Rules:
- The machine is small. Every cargo command runs with CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2, for example
  `CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 cargo test`. Never run several cargo commands at once.
- Before each commit run, with those variables: `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings`
  and the tests of the crates you touched.
- Commit messages are one plain sentence in sentence case, like "Fix the status line when the model is unknown".
  No Co-Authored-By or other trailers, and no mention of Claude, AI or agents in commits, the PR title or body.
- Change only what the fix needs.
- You may run without approval prompts. Stay inside this worktree: do not read, write or delete anything
  outside it, and do not change global git or gh configuration.
- Never force-push, and never push to staging or master. Push only your own branch.
- Use only these gh commands: `gh pr create`, `gh pr view`, `gh pr diff`, `gh pr checks`, `gh issue view`,
  `gh run view`. Never merge, close or delete anything with gh.]]

local function fix_prompt(job)
    return string.format([[
You are fixing GitHub issue #%s of %s (H7, a coding-agent CLI written in Rust). This folder is a fresh
git worktree on branch %s, made from origin/%s.

Issue #%s: %s

%s

Do this:
1. Find the cause and fix it with the smallest change that solves it. Add or update tests that fail
   without the fix and pass with it.
2. Check it as the rules below say.
3. Commit, then push: `git push -u origin %s`.
4. Open a pull request against %s:
   `gh pr create --repo %s --base %s --head %s --title "(dispatch/#%s): <short summary of the fix>" --body-file <file>`
   The body starts with the line `Received triage from internal dispatch`, then the line `Fixes #%s`,
   then says what changed and how you tested it.
5. End your reply with the PR URL on its own line.

%s]], job.key, REPO, job.branch, BASE, job.key, job.title, clip(job.issue_text, 20000), job.branch, BASE, REPO, BASE,
        job.branch, job.key, job.key, RULES)
end

local function review_prompt(job)
    return string.format([[
Review pull request #%s of %s. It is meant to fix issue #%s: %s

Read the diff with `gh pr diff %s --repo %s`, the issue with `gh issue view %s --repo %s`, and the code
around the change in this worktree (branch %s; run `git pull` first). Do not edit files, commit or push.
You may run without approval prompts: stay inside this worktree, and use only `gh pr diff`, `gh pr view`,
`gh pr checks`, `gh issue view` and `gh run view`. Never merge, close or delete anything with gh.

Be critical. Check:
- correctness: does it fix the issue, completely, without breaking anything else?
- tests: is there a test that fails without the fix? Are the existing tests still valid?
- scope: no unrelated changes, refactors or formatting churn.
- commits and PR: plain sentence-case messages, no Co-Authored-By or mention of AI; the PR targets %s,
  its title starts with (dispatch/#%s): and its body starts with the lines
  `Received triage from internal dispatch` and `Fixes #%s`.

Finish with your verdict on the last lines: the word VERDICT, a colon, and APPROVE if it can be merged
as it is, or CHANGES followed by a numbered list of what must change.]], tostring(job.pr), REPO, job.key, job.title,
        tostring(job.pr), REPO, job.key, REPO, job.branch, BASE, job.key, job.key)
end

local function verdict_of(text)
    local v = nil
    for w in string.gmatch(text or "", "VERDICT%s*%**%s*:%s*%**%s*(%u+)") do
        v = w
    end
    if v == "APPROVE" or v == "APPROVED" then
        return "APPROVE"
    elseif v == "CHANGES" then
        return "CHANGES"
    end
    return nil
end

-- The PR, CI and the merge -------------------------------------------------

local function pr_view(job)
    if job.dry then
        return { number = "DRY", url = "(dry run)", baseRefName = BASE, headRefOid = "dry", state = "OPEN" }
    end
    local res = run("gh", { "pr", "list", "--repo", REPO, "--head", job.branch, "--state", "open",
        "--json", "number,url,baseRefName,headRefOid,state" })
    local list = h7.json.decode(res.stdout)
    return list[1]
end

local function failure_logs(failed)
    local parts = {}
    for _, check in ipairs(failed) do
        local job_id = string.match(check.link or "", "/actions/runs/%d+/job/(%d+)")
        local log = ""
        if job_id then
            local res = run("gh", { "run", "view", "--job", job_id, "--log-failed", "--repo", REPO }, { allow_fail = true, timeout = 120000 })
            log = tail(res.stdout ~= "" and res.stdout or res.stderr, 150)
        end
        table.insert(parts, "### " .. tostring(check.workflow or "") .. " / " .. tostring(check.name)
            .. " (" .. tostring(check.state) .. ")\n" .. tostring(check.link or "") .. "\n```\n" .. clip(log, 12000) .. "\n```")
    end
    return clip(table.concat(parts, "\n\n"), 40000)
end

-- true when every check passed; false, logs when one failed; nil, why when it could not tell.
local function wait_ci(job)
    if job.dry then
        say(job, "dry run: gh pr checks " .. tostring(job.pr) .. " --repo " .. REPO .. " --watch (pretending green)")
        return true
    end
    local deadline = h7.now() + (h7.settings.get("ci_timeout_min") or 90) * 60000
    local started = h7.now()
    h7.sleep(20000) -- let the checks of the last push appear
    while true do
        check_cancel(job)
        local res = run("gh", { "pr", "checks", tostring(job.pr), "--repo", REPO,
            "--json", "name,state,bucket,link,workflow" }, { allow_fail = true, timeout = 60000 })
        local ok, list = pcall(h7.json.decode, res.stdout ~= "" and res.stdout or "null")
        if ok and type(list) == "table" and #list > 0 then
            local pending, failed = 0, {}
            for _, c in ipairs(list) do
                if c.bucket == "pending" then
                    pending += 1
                elseif c.bucket == "fail" or c.bucket == "cancel" then
                    table.insert(failed, c)
                end
            end
            if pending == 0 then
                if #failed == 0 then
                    return true
                end
                return false, failure_logs(failed)
            end
        elseif h7.now() - started > 5 * 60000 then
            return nil, "no CI checks reported for PR #" .. tostring(job.pr)
        end
        if h7.now() > deadline then
            return nil, "CI did not finish in time"
        end
        h7.sleep(30000)
    end
end

local function merge(job)
    set_state(job, "merging")
    local pr = pr_view(job)
    if not pr then
        error({ code = "failed", message = "PR #" .. tostring(job.pr) .. " is not open any more" }, 0)
    end
    if pr.baseRefName ~= BASE then
        error({ code = "failed", message = "PR #" .. tostring(job.pr) .. " targets " .. tostring(pr.baseRefName) .. ", not " .. BASE }, 0)
    end
    if not job.dry and pr.headRefOid ~= job.reviewed then
        return false -- new commits since the review: review again
    end
    act(job, "gh", { "pr", "merge", tostring(job.pr), "--rebase", "--repo", REPO }, { timeout = 120000 })
    return true
end

-- One dispatch -------------------------------------------------------------

local function next_dry_verdict(job)
    local list = string.split(h7.settings.get("dry_run_verdicts") or "", ",")
    job.dry_reviews += 1
    local v = trim(list[job.dry_reviews] or "APPROVE")
    say(job, "dry run: pretending the review says " .. v)
    return if v == "CHANGES" then "CHANGES" else "APPROVE"
end

local function review(job)
    set_state(job, "reviewing")
    local pr = pr_view(job)
    job.reviewed = pr and pr.headRefOid
    local reply
    if not job.review_session then
        job.review_session = new_session(job, "dispatch #" .. job.key .. " review")
        render()
        reply = ask(job, job.review_session, review_prompt(job))
    else
        reply = ask(job, job.review_session, "The PR has new commits. Review the updated diff of PR #"
            .. tostring(job.pr) .. " again in the same way, and finish with the verdict line.")
    end
    local verdict = verdict_of(reply)
    if not verdict and not job.dry then
        reply = ask(job, job.review_session, "Give your verdict now: the word VERDICT, a colon, then APPROVE or CHANGES with the list.")
        verdict = verdict_of(reply)
    end
    if not verdict and job.dry then
        verdict = next_dry_verdict(job)
    end
    return verdict, reply
end

local function send_back(job, why, text)
    job.round += 1
    local max = h7.settings.get("max_rounds") or 3
    if job.round > max then
        error({ code = "failed", message = why .. " after " .. max .. " rounds; stopped. Sessions and worktree are left as they are." }, 0)
    end
    set_state(job, "fixing")
    announce(job, "#" .. job.key .. ": " .. why .. ", round " .. job.round .. " back to the fix session", "warn")
    ask(job, job.fix_session, text .. "\n\nApply this with the same rules as before, commit, push to "
        .. job.branch .. ", and reply when it is pushed.")
end

local function run_job(job, ctx)
    file_issue(job, ctx)
    if not h7.settings.get("fix") then
        set_state(job, "filed")
        return
    end
    make_worktree(job)

    set_state(job, "fixing")
    job.fix_session = new_session(job, "dispatch #" .. job.key)
    render()
    if job.unattended then
        say(job, "fix session " .. job.fix_session .. " started in bypass (granted in config.toml)")
    else
        say(job, "fix session " .. job.fix_session .. " started; approve its requests in your H7 window")
    end
    ask(job, job.fix_session, fix_prompt(job))

    local pr = pr_view(job)
    if not pr then
        ask(job, job.fix_session, "I can not find an open PR for branch " .. job.branch
            .. ". Push the branch and open the PR as described, then reply with its URL.")
        pr = pr_view(job)
    end
    if not pr then
        error({ code = "failed", message = "the fix session opened no PR for " .. job.branch }, 0)
    end
    job.pr = pr.number
    announce(job, "#" .. job.key .. ": PR #" .. tostring(pr.number) .. " opened " .. tostring(pr.url))

    for _ = 1, 12 do
        local verdict, reply = review(job)
        if verdict == nil then
            error({ code = "failed", message = "the review gave no verdict" }, 0)
        end
        announce(job, "#" .. job.key .. ": review says " .. verdict, if verdict == "APPROVE" then "info" else "warn")
        if verdict == "CHANGES" then
            send_back(job, "review asked for changes", "The review of PR #" .. tostring(job.pr)
                .. " asks for changes:\n\n" .. clip(reply, 20000))
        else
            set_state(job, "ci")
            local green, detail = wait_ci(job)
            if green == nil then
                error({ code = "failed", message = detail }, 0)
            elseif green == false then
                announce(job, "#" .. job.key .. ": CI failed", "warn")
                send_back(job, "CI failed", "CI failed on PR #" .. tostring(job.pr) .. ". The failing checks and their logs:\n\n" .. detail)
            else
                announce(job, "#" .. job.key .. ": CI green")
                if merge(job) then
                    set_state(job, "merged")
                    announce(job, "#" .. job.key .. ": merged PR #" .. tostring(job.pr) .. " into " .. BASE)
                    for _, s in ipairs({ job.review_session, job.fix_session }) do
                        pcall(h7.sessions.close, s)
                    end
                    remove_worktree(job)
                    return
                end
                say(job, "the PR got new commits after the review; reviewing again")
            end
        end
    end
    error({ code = "failed", message = "too many review passes; stopped" }, 0)
end

local function start(text, ctx)
    local dry = h7.settings.get("dry_run") == true
    local key
    if dry then
        dry_count += 1
        key = "dry-" .. dry_count
    else
        key = "new-" .. tostring(#jobs + 1)
    end
    local job = {
        key = key,
        text = text,
        title = chars(trim(string.match(text, "^[^\n]*") or text), 72),
        state = "filing",
        round = 0,
        dry = dry,
        dry_reviews = 0,
        backend = trim(h7.settings.get("backend")),
        notice = ctx.notice,
    }
    table.insert(jobs, job)
    by_key[key] = job
    render()
    job.task = h7.task.spawn(function()
        local ok, e = pcall(run_job, job, ctx)
        if not ok then
            if job.cancelled then
                set_state(job, "cancelled")
                announce(job, "dispatch " .. job.key .. " cancelled", "warn")
            else
                set_state(job, "stopped")
                announce(job, "dispatch " .. job.key .. " stopped: " .. message(e), "error")
            end
        end
    end, {
        timeout = TASK_TIMEOUT,
        finally = function()
            if job.cancelled and not TERMINAL[job.state] then
                job.state = "cancelled"
                render()
            elseif not TERMINAL[job.state] then
                job.state = "stopped"
                render()
                pcall(h7.ui.notify, "dispatch " .. job.key .. " ran out of time", { level = "error" })
            end
        end,
    })
    return job
end

h7.command({
    name = "dispatch",
    description = "File an issue on hkfe/h7; agents fix, review and merge it",
}, function(args, ctx)
    local text = trim(args)
    if text == "" then
        error({ code = "invalid_argument", message = "usage: /dispatch <what's wrong>" }, 0)
    end
    local job = start(text, ctx)
    ctx.notice("dispatching " .. job.key .. (if job.dry then " (dry run)" else "") .. ": " .. job.title)
end)

h7.command({
    name = "dispatch-stop",
    description = "Stop a dispatch (its issue number or key); sessions and worktree stay",
}, function(args, ctx)
    local key = string.gsub(trim(args), "^#", "")
    local job = by_key[key]
    if not job or TERMINAL[job.state] then
        error({ code = "invalid_argument", message = "no running dispatch " .. key }, 0)
    end
    job.cancelled = true
    for _, s in ipairs({ job.fix_session, job.review_session }) do
        if s then
            pcall(h7.sessions.interrupt, s)
        end
    end
    if job.task then
        pcall(job.task.cancel)
    end
    ctx.notice("stopping dispatch " .. key .. "; its sessions and worktree stay")
end)

h7.command({
    name = "dispatch-selftest",
    description = "Run the scrubber's self-test",
}, function(_, ctx)
    local failures, count = selftest(scrubber.scrub)
    if #failures == 0 then
        ctx.notice("scrubber self-test: all " .. count .. " cases pass")
    else
        ctx.notice("scrubber self-test: " .. #failures .. " of " .. count .. " failed:\n" .. table.concat(failures, "\n"), "error")
    end
end)
