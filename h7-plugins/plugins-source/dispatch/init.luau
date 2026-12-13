-- dispatch: `/dispatch <issue>` and a pull request comes back. Each dispatch gets a number (D1,
-- D2, ... per repository), a fresh git worktree on its own branch, a fixer session that fixes the
-- issue there (for a report in the user's words, it first writes the issue up and H7 files it
-- with `gh issue create`), a reviewer session that reviews the fix (findings go back to the fixer, at most 3
-- rounds), then a push and `gh pr create`. The fixer hears the outcome; the sessions are closed
-- and the worktree removed.
--
-- Each dispatch is a durable job (h7.job): it survives a plugin reload and a server restart and
-- goes on from its last checkpoint. Every step is safe to run again (it first looks for what an
-- earlier attempt made). Transport: AgentTunnel asks, answered by the agent's h7_reply or by
-- H7's auto-reply when its turn ends, so no "done" and no verdict is lost.
--
-- The records (numbers, phases, sessions, PR links) live in the plugin's data folder,
-- `dispatches.json`; the worktrees under `worktrees/<repo id>/D<n>` next to it.
--
-- With the `repo` setting (or an issue URL that names a repository), the dispatch works on a
-- GitHub repository wherever H7 is open: its own clone in `clones/<owner>_<name>` of the data
-- folder, fetched before each dispatch, with `--repo` on every gh call. That clone is used even
-- when the session's folder is a clone of the same repository: the plugin owns it, so its
-- remote is the repository itself (not a fork or a renamed remote), it has no work in progress
-- of the user's, and it is found the same way from every folder.

local text = require("lib/text")

local ASK_MAX_MS = 1800000
local MAX_ROUNDS = text.MAX_ROUNDS
local DATA = string.gsub(h7.home, "\\", "/") .. "/plugin-data/" .. h7.plugin.name
local FILE = DATA .. "/dispatches.json"
local USAGE = "usage: /dispatch <issue> (free text, #123, 123 or an issue URL) | /dispatch | /dispatch list | /dispatch cancel D<n>"

h7.setting("mode", {
    type = "string",
    default = "bypassPermissions",
    description = "Mode of the fixer and reviewer; one that does not ask needs [plugins.dispatch] allow_modes in config.toml",
})
h7.setting("backend", {
    type = "string",
    default = "",
    description = "Backend of the fixer and reviewer (\"\" = the backend of the session that ran /dispatch)",
})
h7.setting("repo", {
    type = "string",
    default = "",
    description = "GitHub repo (owner/name) for issues and PRs, from any folder (\"\" = the session's repository)",
})
h7.setting("base", {
    type = "string",
    default = "",
    description = "Branch the fix starts from and the PR targets (\"\" = staging if it exists, else the default branch)",
})
h7.setting("timeout_min", {
    type = "number",
    default = 120,
    description = "Most minutes the fixer or the reviewer may take for one turn (1 to 240)",
})
h7.setting("max_diff_kb", {
    type = "number",
    default = 32,
    description = "Most KiB of diff sent to the reviewer; it reads the rest itself",
})

local function fail(message: string, code: string?): never
    error({ code = code or "failed", message = message }, 0)
end

local function invalid(message: string): never
    fail(message, "invalid_argument")
end

local function message_of(e: any): string
    return tostring(if type(e) == "table" then e.message else e)
end

local function word(s: string): (string?, string)
    local w, rest = string.match(s, "^%s*(%S+)%s*(.*)$")
    return w, rest or ""
end

----------------------------------------------------------------------------------------------
-- Records

-- { repos = { [repo id] = { root, next, items = { ["D1"] = record } } } }. Only this plugin
-- instance writes the file, and a read-modify-write never yields, so no lock is needed.
local db = { repos = {} }
do
    local ok, raw = pcall(h7.fs.read, FILE)
    if ok then
        local okj, value = pcall(h7.json.decode, raw)
        if okj and type(value) == "table" and type(value.repos) == "table" then
            db = value
        end
    end
end

local function save()
    local ok, e = pcall(h7.fs.write, FILE, h7.json.encode(db))
    if not ok then
        h7.log.warn("cannot save " .. FILE .. ": " .. message_of(e))
    end
end

local function repo_entry(repo_id: string, root: string)
    local r = db.repos[repo_id]
    if r == nil then
        r = { root = root, next = 1, items = {} }
        db.repos[repo_id] = r
    end
    return r
end

local function get(repo_id: string, id: string)
    local r = db.repos[repo_id]
    return r and r.items[id]
end

-- Every record, newest first; of one repository when `repo_id` is given.
local function all(repo_id: string?)
    local out = {}
    for rid, r in db.repos do
        if repo_id == nil or rid == repo_id then
            for _, d in r.items do
                table.insert(out, d)
            end
        end
    end
    table.sort(out, function(a, b)
        return (a.started or 0) > (b.started or 0)
    end)
    return out
end

local function running(d): boolean
    return d.phase ~= "done" and d.phase ~= "failed" and d.phase ~= "cancelled" and d.phase ~= "needs you"
end

----------------------------------------------------------------------------------------------
-- Telling the user: progress lines in the session that ran /dispatch

local ctxs = {} -- "<repo id>/D<n>" -> the CommandCtx of the /dispatch that started it

local function key(d): string
    return d.repo_id .. "/" .. d.id
end

-- `h7 plugin logs dispatch` shows every progress line and phase, so the last step before a
-- failure is there even when nobody saw the notices.
local function log(level: string?, line: string)
    if level == "error" then
        h7.log.error(line)
    elseif level == "warn" then
        h7.log.warn(line)
    else
        h7.log.info(line)
    end
end

local function say(d, line: string, level: string?)
    local full = d.id .. " · " .. line
    log(level, full)
    local ctx = ctxs[key(d)]
    if ctx and pcall(ctx.notice, full, level) then
        return
    end
    -- After a reload or a restart there is no command context: a toast instead.
    pcall(h7.ui.notify, "dispatch " .. full, { level = level })
end

local function set(d, fields)
    if fields.phase ~= nil and fields.phase ~= d.phase then
        log(nil, string.format("%s · phase %s%s", d.id, tostring(fields.phase),
            if fields.note then " · " .. tostring(fields.note) else ""))
    end
    for k, v in fields do
        d[k] = v
    end
    save()
    h7.status_changed()
end

----------------------------------------------------------------------------------------------
-- git and gh

local function run(program: string, cwd: string, args: { string }, timeout: number?, stdin: string?)
    h7.log.debug(text.cut(program .. " " .. table.concat(args, " "), 200) .. " (in " .. cwd .. ")")
    local ok, r = pcall(h7.exec, program, args, { cwd = cwd, timeout = timeout or 60000, stdin = stdin })
    if not ok then
        fail("cannot run " .. program .. ": " .. message_of(r))
    end
    if r.timed_out then
        fail(program .. " " .. args[1] .. " timed out")
    end
    return r
end

local function why_of(r): string
    return string.match(r.stderr or "", "^%s*([^\r\n]+)") or string.match(r.stdout or "", "^%s*([^\r\n]+)") or ("exit " .. tostring(r.code))
end

local function git(cwd: string, args: { string }, timeout: number?): string
    local r = run("git", cwd, args, timeout)
    if r.code ~= 0 then
        fail("git " .. args[1] .. ": " .. why_of(r))
    end
    return (string.gsub(r.stdout, "%s+$", ""))
end

local function git_ok(cwd: string, args: { string }): string?
    local r = run("git", cwd, args)
    if r.code ~= 0 then
        return nil
    end
    local out = string.gsub(r.stdout, "%s+$", "")
    return out
end

local function norm(path: string): string
    local p = string.gsub(path, "\\", "/")
    p = string.gsub(p, "(.)/+$", "%1")
    return p
end

-- FNV-1a of the normalised root, as the worktree plugin names repositories.
local function repo_id_of(root: string): string
    local s = norm(root)
    if h7.platform.os == "windows" then
        s = string.lower(s)
    end
    local hash = 2166136261
    for i = 1, #s do
        hash = bit32.bxor(hash, string.byte(s, i))
        hash = (hash * 16777619) % 4294967296
    end
    return string.format("%08x", hash)
end

-- The main worktree of the repository `cwd` is in: `{ root, id }`.
local function repo_of(cwd: string?)
    if type(cwd) ~= "string" or cwd == "" then
        invalid("this session has no folder")
    end
    local r = run("git", cwd, { "rev-parse", "--show-toplevel" })
    if r.code ~= 0 then
        invalid("not a git repository: " .. cwd)
    end
    local common = norm(git(cwd, { "rev-parse", "--path-format=absolute", "--git-common-dir" }))
    local root = string.match(common, "^(.*)/%.git$")
    if root == nil then
        invalid("a bare repository or a separate git dir is not supported")
    end
    return { root = root, id = repo_id_of(root) }
end

local function has_ref(cwd: string, ref: string): boolean
    return git_ok(cwd, { "rev-parse", "--verify", "--quiet", "--end-of-options", ref .. "^{commit}" }) ~= nil
end

local function has_origin(root: string): boolean
    local remotes = git_ok(root, { "remote" }) or ""
    for _, r in string.split(remotes, "\n") do
        if string.gsub(r, "%s+$", "") == "origin" then
            return true
        end
    end
    return false
end

-- The integration branch: the `base` setting, else staging, else origin's default branch, else
-- main or master, else the current branch. Returns `(name, start ref)`.
local function integration_base(root: string): (string, string)
    local origin = has_origin(root)
    local setting = h7.settings.get("base")
    local name = if type(setting) == "string" and setting ~= "" then setting else nil
    if name and (string.match(name, "^%-") or string.find(name, "%s")) then
        invalid("not a valid base branch: " .. name)
    end
    if name == nil then
        if has_ref(root, "refs/remotes/origin/staging") or has_ref(root, "refs/heads/staging") then
            name = "staging"
        else
            local head = git_ok(root, { "symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD" })
            if head and head ~= "" then
                name = (string.gsub(head, "^origin/", ""))
            else
                for _, b in { "main", "master" } do
                    if has_ref(root, "refs/heads/" .. b) then
                        name = b
                        break
                    end
                end
                name = name or git_ok(root, { "symbolic-ref", "--quiet", "--short", "HEAD" })
            end
        end
    end
    if name == nil or name == "" then
        invalid("cannot tell which branch to start from; set the dispatch plugin's base setting")
    end
    if origin then
        -- Best effort: the newest base, without failing offline.
        pcall(run, "git", root, { "fetch", "--quiet", "origin", "--end-of-options", name }, 120000)
        if has_ref(root, "refs/remotes/origin/" .. name) then
            return name, "origin/" .. name
        end
    end
    if not has_ref(root, name) then
        invalid("no branch named " .. name)
    end
    return name, name
end

-- Whether git knows the dispatch's worktree: by its path, or by its branch being checked out
-- (git may spell the path another way than H7's home does, e.g. a Windows 8.3 short name).
local function worktree_exists(d): boolean
    local list = git_ok(d.root, { "worktree", "list", "--porcelain" }) or ""
    local want = string.lower(norm(d.worktree))
    local branch = "refs/heads/" .. d.branch
    for _, line in string.split(list, "\n") do
        line = (string.gsub(line, "\r$", ""))
        local path = string.match(line, "^worktree (.+)$")
        if path and string.lower(norm(path)) == want then
            return true
        end
        if string.match(line, "^branch (.+)$") == branch then
            return true
        end
    end
    return false
end

local function add_worktree(d)
    if worktree_exists(d) then
        return
    end
    pcall(run, "git", d.root, { "worktree", "prune" })
    if has_ref(d.root, "refs/heads/" .. d.branch) then
        git(d.root, { "worktree", "add", "--", d.worktree, d.branch }, 600000)
    else
        git(d.root, { "worktree", "add", "--no-track", "-b", d.branch, "--", d.worktree, d.start }, 600000)
    end
end

-- Commits what the agent left uncommitted, so nothing it did is lost.
local function commit_leftovers(d)
    local status = git(d.worktree, { "status", "--porcelain" })
    if status ~= "" then
        git(d.worktree, { "add", "-A" })
        local r = run("git", d.worktree, { "commit", "-q", "-m", d.id .. ": " .. (d.title or "dispatch fix") })
        if r.code ~= 0 then
            local out = (r.stderr or "") .. (r.stdout or "")
            if string.find(out, "Author identity unknown", 1, true) or string.find(out, "tell me who you are", 1, true) then
                fail("git has no user to commit the fix as in " .. d.root
                    .. ": set one with git config --global user.name and user.email, then dispatch again")
            end
            fail("git commit: " .. why_of(r))
        end
    end
end

local function commits_ahead(d, cwd: string): number
    local n = git_ok(cwd, { "rev-list", "--count", d.start .. ".." .. d.branch, "--" })
    return tonumber(n) or 0
end

-- What the reviewer reviews: `{ range, diff }`.
local function collect(d)
    local fork = git_ok(d.worktree, { "merge-base", "--end-of-options", d.start, "HEAD" }) or d.start
    local diff = git(d.worktree, { "-c", "core.quotepath=off", "diff", "--no-color", "--no-ext-diff", "--end-of-options", fork, "--" })
    local max = math.clamp(math.floor(tonumber(h7.settings.get("max_diff_kb")) or 32), 4, 512) * 1024
    if #diff > max then
        diff = string.sub(diff, 1, max)
            .. string.format("\n[diff cut at %d KiB; run `git diff %s` for the rest]", max // 1024, string.sub(fork, 1, 12))
    end
    return {
        range = string.format("everything on %s since it left %s (`git diff %s`)", d.branch, d.base, string.sub(fork, 1, 12)),
        diff = diff,
    }
end

local function gh(cwd: string?, args: { string }, timeout: number?, stdin: string?)
    h7.log.debug(text.cut("gh " .. table.concat(args, " "), 200) .. (if cwd then " (in " .. cwd .. ")" else ""))
    local ok, r = pcall(h7.exec, "gh", args, { cwd = cwd, timeout = timeout or 60000, stdin = stdin })
    if not ok then
        fail("cannot run gh (is the GitHub CLI installed and logged in?): " .. message_of(r))
    end
    if r.timed_out then
        fail("gh " .. args[1] .. " " .. (args[2] or "") .. " timed out")
    end
    return r
end

local function fetch_issue(root: string, issue, slug: string?)
    local args = { "issue", "view", issue.url or tostring(issue.number), "--json", "number,title,body,url" }
    if slug then
        args[3] = tostring(issue.number)
        table.insert(args, "--repo")
        table.insert(args, slug)
    end
    local r = gh(root, args)
    if r.code ~= 0 then
        invalid(string.format("gh issue view %s: %s", issue.url or ("#" .. issue.number), why_of(r)))
    end
    local ok, value = pcall(h7.json.decode, r.stdout)
    if not ok or type(value) ~= "table" then
        fail("gh issue view gave no issue")
    end
    return {
        number = tonumber(value.number) or issue.number,
        title = text.cut(tostring(value.title or ""), 120),
        body = text.cut(tostring(value.body or ""), 16000),
        url = if type(value.url) == "string" then value.url else issue.url,
    }
end

-- `owner/name`, or nil for anything else.
local function valid_slug(s: string?): string?
    if type(s) ~= "string" then
        return nil
    end
    local owner, name = string.match(s, "^([%w][%w%-]*)/([%w%-%._]+)$")
    if owner == nil or name == "." or name == ".." then
        return nil
    end
    return s
end

-- The `repo` setting: `owner/name`, or nil when unset.
local function setting_slug(): string?
    local value = h7.settings.get("repo")
    if type(value) ~= "string" then
        return nil
    end
    value = (string.gsub(string.gsub(value, "^%s+", ""), "%s+$", ""))
    value = (string.gsub(value, "%.git$", ""))
    if value == "" then
        return nil
    end
    local slug = valid_slug(value)
    if slug == nil then
        invalid("the dispatch plugin's repo setting is not owner/name: " .. value)
    end
    return slug
end

-- The plugin's own clone of GitHub repository `slug`: `{ root, id, slug }`. Nothing is cloned.
local function clone_of(slug: string)
    local root = DATA .. "/clones/" .. string.lower((string.gsub(slug, "/", "_")))
    return { root = root, id = repo_id_of(root), slug = slug }
end

-- The clone of `slug`, cloned with `gh repo clone` on first use and fetched every time.
local function ensure_clone(slug: string)
    local repo = clone_of(slug)
    if not h7.fs.exists(repo.root .. "/.git") then
        if h7.fs.exists(repo.root) then
            fail(repo.root .. " is not a git clone; remove it and dispatch again")
        end
        local r = gh(nil, { "repo", "clone", slug, repo.root }, 600000)
        if r.code ~= 0 then
            fail("gh repo clone " .. slug .. ": " .. why_of(r))
        end
    else
        local r = run("git", repo.root, { "fetch", "--quiet", "--prune", "origin" }, 300000)
        if r.code ~= 0 then
            h7.log.warn("git fetch in " .. repo.root .. ": " .. why_of(r))
        end
    end
    return repo
end

-- Whether the session's folder is a clone of GitHub repository `slug` (its origin names it).
local function session_is(cwd: string?, slug: string): boolean
    local ok, repo = pcall(repo_of, cwd)
    if not ok then
        return false
    end
    local url = git_ok(repo.root, { "remote", "get-url", "origin" }) or ""
    local named = string.match(url, "github%.com[:/]+([^/]+/[^/]+)$")
    named = named and (string.gsub(string.gsub(named, "/+$", ""), "%.git$", ""))
    return named ~= nil and string.lower(named) == string.lower(slug)
end

-- The GitHub repository a dispatch works on, through the plugin's clone; nil for the
-- session's own repository. An issue URL names its repository; else the repo setting. A URL of
-- the session's own repository, with the setting unset, stays in the session's repository.
local function target_slug(ctx, issue): string?
    local slug = setting_slug()
    if issue.repo == nil then
        return slug
    end
    local named = valid_slug(issue.repo)
    if named == nil then
        invalid("not a GitHub repository: " .. issue.repo)
    end
    if slug and string.lower(slug) == string.lower(named) then
        return slug
    end
    if slug == nil and session_is(ctx.cwd, named) then
        return nil
    end
    return named
end

-- The repository /dispatch list and cancel look at: the `repo` setting's clone, else the
-- session's.
local function current_repo(ctx)
    local slug = setting_slug()
    return if slug then clone_of(slug) else repo_of(ctx.cwd)
end

-- `--repo <slug>` for a dispatch on a GitHub repository through the plugin's clone.
local function with_repo(d, args: { string }): { string }
    if d.slug then
        table.insert(args, 3, "--repo")
        table.insert(args, 4, d.slug)
    end
    return args
end

-- The labels the repository has, by lower-case name; empty when gh can't tell.
local function repo_labels(d): { [string]: string }
    local out = {}
    local r = gh(d.root, with_repo(d, { "label", "list", "--json", "name", "--limit", "200" }))
    if r.code ~= 0 then
        return out
    end
    local ok, value = pcall(h7.json.decode, r.stdout)
    if ok and type(value) == "table" then
        for _, l in value do
            if type(l) == "table" and type(l.name) == "string" then
                out[string.lower(l.name)] = l.name
            end
        end
    end
    return out
end

-- The issue an earlier attempt filed with this title, if any: `(number, url)`.
local function filed_issue(d, title: string): (number?, string?)
    local r = gh(d.root, with_repo(d, {
        "issue", "list", "--state", "all", "--author", "@me",
        "--search", title .. " in:title", "--json", "number,title,url", "--limit", "20",
    }))
    if r.code ~= 0 then
        return nil, nil
    end
    local ok, value = pcall(h7.json.decode, r.stdout)
    if ok and type(value) == "table" then
        for _, i in value do
            if type(i) == "table" and i.title == title and tonumber(i.number) then
                return tonumber(i.number), if type(i.url) == "string" then i.url else nil
            end
        end
    end
    return nil, nil
end

-- Files the triaged issue: `(number, url)`.
local function file_issue(d, triage): (number, string)
    local args = with_repo(d, { "issue", "create", "--title", triage.title, "--body-file", "-" })
    for _, l in triage.labels do
        table.insert(args, "--label")
        table.insert(args, l)
    end
    local r = gh(d.root, args, 120000, triage.body)
    if r.code ~= 0 then
        fail("gh issue create: " .. why_of(r))
    end
    local url, n = nil, nil
    for line in string.gmatch(r.stdout, "[^\r\n]+") do
        local m = string.match(line, "^https?://%S+/issues/(%d+)")
        if m then
            url, n = line, tonumber(m)
        end
    end
    if n == nil or url == nil then
        fail("gh issue create printed no issue link")
    end
    return n, url
end

-- What the "Debug info" section of a filed issue says: versions, platform, and the backend,
-- model and mode of the session that ran /dispatch. Nothing that names the user or the machine.
local function debug_info(d)
    local info = {
        version = h7.version,
        os = h7.platform.os,
        arch = h7.platform.arch,
        backend = d.backend,
        session = d.origin,
        mode = "default",
    }
    local ok, origin = pcall(h7.sessions.get, d.origin)
    if ok and type(origin) == "table" then
        if type(origin.model) == "string" then
            info.model = origin.model
        end
        if type(origin.mode) == "string" then
            info.mode = origin.mode
        end
    end
    local function first_line(r): string?
        return if r.code == 0 then string.match(r.stdout or "", "^%s*([^\r\n]+)") else nil
    end
    local okg, g = pcall(run, "git", d.root, { "--version" })
    info.git = if okg then first_line(g) else nil
    local okh, r = pcall(gh, nil, { "--version" })
    info.gh = if okh then first_line(r) else nil
    return info
end

local function pr_number_of(url: string?): number?
    return url and tonumber(string.match(url, "/pull/(%d+)"))
end

-- The PR an earlier attempt opened for the branch, if any.
local function existing_pr(d): string?
    local r = gh(d.worktree, with_repo(d, { "pr", "view", d.branch, "--json", "url" }))
    if r.code ~= 0 then
        return nil
    end
    local ok, value = pcall(h7.json.decode, r.stdout)
    return if ok and type(value) == "table" and type(value.url) == "string" then value.url else nil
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

-- The permission mode to ask for on `backend` for the `mode` setting: Codex's no-approval mode
-- is `full-access`; `nil, why` when nothing maps.
local function mode_for(backend: string, wanted: string): (string?, string?)
    if wanted == "" or wanted == "default" then
        return nil, nil
    end
    if backend == "codex" then
        if wanted == "bypassPermissions" or wanted == "full-access" then
            return "full-access", nil
        end
        if wanted == "read-only" then
            return wanted, nil
        end
        return nil, "Codex has no mode like " .. wanted
    end
    return wanted, nil
end

-- The asking mode to fall back to: Codex asks only in read-only (or plan).
local function asking_mode(backend: string): string?
    return if backend == "codex" then "read-only" else nil
end

local function create_session(d, role: string): string
    local setting = h7.settings.get("mode")
    local wanted = if type(setting) == "string" then setting else ""
    local mode, unmapped = mode_for(d.backend, wanted)
    local opts = {
        backend = d.backend,
        cwd = d.worktree,
        labels = { role = role .. "·" .. d.id, dispatch = d.id, ["dispatch-repo"] = d.repo_id },
    }
    -- The session that ran /dispatch: its agent's h7_sessions lists this session too, though it
    -- runs in the plugin's data folder.
    if type(d.origin) == "string" and d.origin ~= "" then
        opts.labels.origin = d.origin
    end
    if mode then
        opts.permission_mode = mode
        local ok, id = pcall(h7.sessions.create, opts)
        if ok then
            return id
        end
        if type(id) ~= "table" or id.code ~= "permission_denied" then
            error(id, 0)
        end
        if not d.mode_noted then
            set(d, { mode_noted = true })
            say(d, string.format(
                "running in default mode: add [plugins.dispatch] allow_modes = [%q] to config.toml for no prompts",
                wanted
            ), "warn")
        end
    elseif unmapped and not d.mode_noted then
        set(d, { mode_noted = true })
        say(d, "running in default mode: " .. unmapped, "warn")
    end
    opts.permission_mode = asking_mode(d.backend)
    return h7.sessions.create(opts)
end

-- A reply that comes after its ask stopped waiting lands in this plugin's inbox; reading it
-- keeps the inbox from filling up.
if h7.has("tunnel") then
    h7.tunnel.on(function(_msg) end)
end

local function timeout_ms(): number
    return math.clamp(math.floor(tonumber(h7.settings.get("timeout_min")) or 120), 1, 240) * 60000
end

-- Asks `session` and returns the answer `(body, data)`. A turn longer than one ask may wait is
-- waited for, and the result of the turn is the answer.
local function ask(session: string, body: string, subject: string): (string, any)
    local timeout = timeout_ms()
    h7.log.info(string.format("asking session %s: %s", session, subject))
    local ok, reply = pcall(h7.tunnel.ask, "session:" .. session, body, {
        subject = subject,
        timeout = math.min(timeout, ASK_MAX_MS),
    })
    if ok then
        if type(reply.data) == "table" and reply.data.error then
            fail("its turn failed: " .. text.cut(reply.body or "", 300))
        end
        h7.log.info(string.format("session %s answered %s (%d characters)", session, subject, #(reply.body or "")))
        return reply.body or "", reply.data
    end
    if type(reply) == "table" and reply.code == "timeout" and timeout > ASK_MAX_MS then
        local r = h7.sessions.wait(session, { ["until"] = "idle", timeout = timeout - ASK_MAX_MS })
        if r.is_error then
            fail("its turn failed: " .. text.cut(tostring(r.result), 300))
        end
        return tostring(r.result or ""), nil
    end
    error(reply, 0)
end

-- Re-attaches to a session that may still be busy with a turn whose ask was lost (the plugin
-- stopped or reloaded meanwhile): waits for the turn to end and returns its result; nil when
-- the session is idle.
local function settle(d, session: string?, role: string): string?
    if session == nil then
        return nil
    end
    local ok, info = pcall(h7.sessions.get, session)
    if not ok or info.state == "exited" then
        return nil
    end
    if info.state ~= "running" and (tonumber(info.queued) or 0) == 0 then
        return nil
    end
    say(d, string.format("re-attached to the %s (session %s): waiting for its turn to end", role, session))
    local r = h7.sessions.wait(session, { ["until"] = "idle", timeout = timeout_ms() })
    if r.is_error then
        fail("its turn failed: " .. text.cut(tostring(r.result), 300))
    end
    h7.log.info(string.format("the %s's turn ended (session %s)", role, session))
    return if type(r.result) == "string" then r.result else nil
end

-- Tells the fixer how the dispatch ended. Stored in its inbox (no turn is spent) and recorded
-- in its log, so the fixer is never left without the outcome.
local function tell_fixer(d, body: string, data)
    if not live(d.fixer) then
        return
    end
    local ok, e = pcall(h7.tunnel.send, "session:" .. d.fixer, body, {
        subject = d.id .. ": " .. (data.outcome or "outcome"),
        deliver = "inbox",
        data = data,
    })
    if not ok then
        say(d, "could not tell the fixer the outcome: " .. message_of(e), "warn")
    end
end

----------------------------------------------------------------------------------------------
-- Cleaning up

-- Closes the sessions and removes the worktree. The local branch goes unless it has commits
-- nobody pushed (it is kept, and the note says so). Safe to run more than once.
local function cleanup(d): string
    local notes = {}
    for _, id in { d.fixer, d.reviewer } do
        if live(id) then
            pcall(h7.sessions.close, id)
        end
    end
    local removed = true
    if worktree_exists(d) then
        local r = run("git", d.root, { "worktree", "remove", "--force", "--", d.worktree }, 120000)
        if r.code ~= 0 then
            removed = false
            table.insert(notes, "could not remove the worktree " .. d.worktree .. ": " .. why_of(r))
        end
    end
    pcall(run, "git", d.root, { "worktree", "prune" })
    if removed and has_ref(d.root, "refs/heads/" .. d.branch) then
        local ahead = commits_ahead(d, d.root)
        local tip = git_ok(d.root, { "rev-parse", "--verify", "--quiet", "refs/heads/" .. d.branch })
        local pushed = git_ok(d.root, { "rev-parse", "--verify", "--quiet", "refs/remotes/origin/" .. d.branch })
        if ahead > 0 and (pushed == nil or pushed ~= tip) then
            table.insert(notes, string.format(
                "kept the local branch %s: %d unpushed commit%s",
                d.branch,
                ahead,
                if ahead == 1 then "" else "s"
            ))
        else
            pcall(run, "git", d.root, { "branch", "-D", "--", d.branch })
        end
    end
    return table.concat(notes, "; ")
end

----------------------------------------------------------------------------------------------
-- The job

-- Stops the loop for the user: the sessions and the worktree stay so they can take over;
-- `/dispatch cancel D<n>` cleans up.
local function needs_you(d, why: string)
    set(d, { phase = "needs you", note = why, ended = h7.now() })
    tell_fixer(d, string.format("Dispatch %s stopped: %s. The user takes over from here; do not act on it unless asked.", d.id, why), {
        outcome = "needs you",
        reason = why,
    })
    say(d, "needs you: " .. why .. string.format(" (/dispatch shows it; /dispatch cancel %s cleans up)", d.id), "warn")
    return { needs_you = why }
end

-- `resumed`: the job goes on after a stop (a reload, a restart, or a recovery): its sessions
-- may be in the middle of a turn whose ask was lost, so the first step waits for it.
local function steps(job, d, s, body, resumed: boolean)
    -- The prompts read the issue text, which the records file does not keep: the job's args
    -- carry the report, its state the body of the issue filed from it.
    local v = setmetatable({ issue_body = s.issue_body or body, report = body }, { __index = d })
    if s.step == "worktree" then
        job:checkpoint(s)
        set(d, { phase = "preparing" })
        add_worktree(d)
        s.step = if d.triage and d.issue_number == nil then "triage" else "fixer"
        job:checkpoint(s)
    end

    -- A plain report: the fixer writes it up as an issue first (it reads the code for that, and
    -- keeps what it learned for the fix), then H7 files it.
    if s.step == "triage" then
        if not live(s.fixer) then
            s.fixer = create_session(d, "fixer")
            set(d, { fixer = s.fixer })
            job:checkpoint(s)
        end
        set(d, { phase = "triage" })
        job:progress(d.id .. " triage")
        say(d, "triage in session " .. s.fixer)
        local labels = repo_labels(d)
        local names = {}
        for _, name in labels do
            table.insert(names, name)
        end
        table.sort(names)
        local reply, data = ask(s.fixer, text.triage_prompt(v, names), d.id .. ": triage")
        local t = text.parse_triage(reply, data)
        local chosen, seen = {}, {}
        for _, l in t.labels do
            local name = labels[string.lower(l)]
            if name and not seen[name] then
                seen[name] = true
                table.insert(chosen, name)
            end
        end
        local title = text.trim(t.title or "")
        s.triage = {
            title = text.cut(if title ~= "" then title else (d.title or d.id), 120),
            body = text.cut(text.issue_body(d, t.body, body or "", debug_info(d)), 60000),
            labels = chosen,
        }
        s.step = "issue"
        job:checkpoint(s)
    end

    if s.step == "issue" then
        set(d, { phase = "filing the issue" })
        local n, url = nil, nil
        if s.issue_tried then
            n, url = filed_issue(d, s.triage.title)
        end
        if n == nil then
            s.issue_tried = true
            job:checkpoint(s)
            n, url = file_issue(d, s.triage)
        end
        s.issue_body = s.triage.body
        v.issue_body = s.issue_body
        set(d, { issue_number = n, issue_url = url, title = s.triage.title })
        say(d, string.format("issue #%d filed: %s", n, url or ""))
        s.step = "fixer"
        job:checkpoint(s)
    end

    if s.step == "fixer" then
        -- Asked to fix before (and cut off by a restart): asked to finish. A fixer that only
        -- did the triage is asked to fix.
        local again = live(s.fixer) and (s.fix_asked or s.triage == nil)
        if not live(s.fixer) then
            s.fixer = create_session(d, "fixer")
            set(d, { fixer = s.fixer })
            job:checkpoint(s)
        end
        s.fix_asked = true
        job:checkpoint(s)
        set(d, { phase = "fixing" })
        job:progress(d.id .. " fixing")
        say(d, "fixing in session " .. s.fixer .. " (" .. d.branch .. ")")
        local done = nil
        if resumed and again then
            resumed = false
            done = settle(d, s.fixer, "fixer")
        end
        if done == nil then
            local prompt = if again then text.resume_prompt(d) else text.fixer_prompt(v)
            done = ask(s.fixer, prompt, d.id .. ": fix " .. text.cut(text.issue_label(d), 80))
        end
        s.summary = text.cut(done, 8000)
        commit_leftovers(d)
        if commits_ahead(d, d.worktree) == 0 then
            return needs_you(d, "the fixer made no change")
        end
        s.step, s.round, s.rounds = "review", 1, {}
        job:checkpoint(s)
    end

    while s.step == "review" or s.step == "handback" do
        if s.step == "review" then
            local reply, data = nil, nil
            if resumed then
                -- A fixer still answering findings, then a reviewer still reviewing.
                resumed = false
                settle(d, s.fixer, "fixer")
                reply = settle(d, s.reviewer, "reviewer")
            end
            if not live(s.reviewer) then
                s.reviewer = create_session(d, "reviewer")
                set(d, { reviewer = s.reviewer })
                job:checkpoint(s)
            end
            set(d, { phase = "reviewing", round = s.round })
            job:progress(string.format("%s reviewing (round %d)", d.id, s.round))
            say(d, string.format("reviewing (round %d)", s.round))
            if reply == nil then
                reply, data = ask(
                    s.reviewer,
                    text.reviewer_prompt(v, s.round, collect(d), s.answer),
                    string.format("%s: review, round %d", d.id, s.round)
                )
            end
            local result = text.parse(reply, data)
            table.insert(s.rounds, { round = s.round, verdict = result.verdict or "unclear", findings = #result.findings })
            if result.verdict == "approve" then
                say(d, string.format("approved (round %d)", s.round))
                s.step = "pr"
                job:checkpoint(s)
                break
            elseif result.verdict ~= "changes" then
                job:checkpoint(s)
                return needs_you(d, string.format("the reviewer gave no clear verdict in round %d", s.round))
            elseif s.round >= MAX_ROUNDS then
                job:checkpoint(s)
                return needs_you(d, string.format("the reviewer still asks for changes after %d rounds", s.round))
            end
            s.handback = text.handback(d, result, reply, s.round)
            s.step = "handback"
            job:checkpoint(s)
            say(d, string.format("changes requested, %d finding%s: back to the fixer", #result.findings, if #result.findings == 1 then "" else "s"))
        end
        if s.step == "handback" then
            if not live(s.fixer) then
                fail("the fixer session " .. tostring(s.fixer) .. " has exited")
            end
            set(d, { phase = "fixing", round = s.round })
            job:progress(string.format("%s fixing findings (round %d)", d.id, s.round))
            local answer = nil
            if resumed then
                resumed = false
                answer = settle(d, s.fixer, "fixer")
            end
            answer = answer or ask(s.fixer, s.handback, string.format("%s: review findings, round %d", d.id, s.round))
            s.answer = text.cut(answer, 8000)
            commit_leftovers(d)
            s.round += 1
            s.step = "review"
            job:checkpoint(s)
        end
    end

    if s.step == "pr" then
        set(d, { phase = "opening PR" })
        job:progress(d.id .. " opening the PR")
        -- An earlier attempt may have opened it already.
        local url = if s.pr_tried then existing_pr(d) else nil
        if url == nil then
            s.pr_tried = true
            job:checkpoint(s)
            if not has_origin(d.root) then
                fail("the repository has no remote named origin to push to")
            end
            git(d.worktree, { "push", "--quiet", "-u", "origin", "--end-of-options", d.branch }, 300000)
            local r = gh(d.worktree, with_repo(d, {
                "pr", "create",
                "--base", d.base,
                "--head", d.branch,
                "--title", d.title ~= "" and d.title or (d.id .. " fix"),
                "--body-file", "-",
            }), 120000, text.pr_body(v, s.summary, s.rounds, h7.version))
            if r.code ~= 0 then
                fail("gh pr create: " .. why_of(r))
            end
            for line in string.gmatch(r.stdout, "[^\r\n]+") do
                if string.match(line, "^https?://") then
                    url = line
                end
            end
            if url == nil then
                fail("gh pr create printed no PR link")
            end
        end
        local n = pr_number_of(url)
        set(d, { pr_url = url, pr_number = n })
        say(d, string.format("PR %s opened: %s", if n then "#" .. n else "", url))
        s.step = "tell"
        job:checkpoint(s)
    end

    if s.step == "tell" then
        tell_fixer(d, string.format(
            "Dispatch %s is done: the reviewer approved your fix and H7 opened %s. This session is closed now; nothing more to do.",
            d.id,
            d.pr_url or "the pull request"
        ), { outcome = "approved", pr = d.pr_url })
        s.step = "cleanup"
        job:checkpoint(s)
    end

    if s.step == "cleanup" then
        set(d, { phase = "cleaning up" })
        local note = cleanup(d)
        set(d, { phase = "done", ended = h7.now(), note = if note ~= "" then note else nil })
        say(d, string.format(
            "done: %s · sessions closed, worktree removed%s",
            if d.pr_number then "PR #" .. d.pr_number else (d.pr_url or "PR opened"),
            if note ~= "" then " · " .. note else ""
        ))
    end
    return { pr = d.pr_url }
end

h7.job.define("dispatch", function(job, args)
    local d = get(args.repo_id, args.id)
    if d == nil then
        fail("dispatch " .. tostring(args.id) .. " has no record")
    end
    -- A recovered dispatch (see `recover`) starts from the state its record allows.
    local s = job.state or args.resume or { step = "worktree" }
    local resumed = job.resumed or args.resume ~= nil
    if resumed then
        h7.log.info(string.format("%s · going on from step %s (phase %s)", d.id, tostring(s.step), tostring(d.phase)))
    end
    -- The issue text is not kept in the records file; the job's args carry it.
    local ok, result = pcall(steps, job, d, s, args.issue_body, resumed)
    if ok then
        save()
        return result
    end
    if type(result) == "table" and result.code == "cancelled" then
        local note = cleanup(d)
        set(d, { phase = "cancelled", ended = h7.now(), note = if note ~= "" then note else nil })
        error(result, 0)
    end
    local why = message_of(result)
    h7.log.error(string.format("%s · failed in step %s: %s", d.id, tostring(s.step), why))
    tell_fixer(d, string.format("Dispatch %s failed: %s. This session is closed now.", d.id, why), { outcome = "failed", reason = why })
    local note = cleanup(d)
    set(d, { phase = "failed", ended = h7.now(), note = why .. (if note ~= "" then "; " .. note else "") })
    say(d, "failed: " .. why .. (if note ~= "" then " · " .. note else " · cleaned up"), "error")
    error({ code = "failed", message = why }, 0)
end)

----------------------------------------------------------------------------------------------
-- Recovering: a dispatch still under way whose job is gone

-- Where a dispatch whose job is gone goes on, from its record: the job state to start from,
-- or `nil, why` when it cannot go on.
local function resume_state(d)
    local p = d.phase
    if p == "starting" or p == "preparing" then
        if d.triage and d.issue_number == nil then
            return nil, "the report it was started with is lost"
        end
        return { step = "worktree" }
    end
    if p == "triage" or p == "filing the issue" then
        if d.issue_number == nil then
            return nil, "the report it was started with is lost (no issue was filed)"
        end
        p = "fixing"
    end
    if p == "fixing" or p == "reviewing" then
        if not live(d.fixer) then
            return nil, string.format("its fixer session %s is gone", tostring(d.fixer))
        end
        if p == "fixing" and (d.round or 0) == 0 then
            return { step = "fixer", fixer = d.fixer, fix_asked = true }
        end
        -- The findings the fixer was answering are lost: the reviewer looks again.
        local round = math.max(d.round or 1, 1) + (if p == "fixing" then 1 else 0)
        if round > MAX_ROUNDS then
            return nil, string.format("the reviewer still asked for changes after %d rounds", round - 1)
        end
        return { step = "review", round = round, rounds = {}, fixer = d.fixer, reviewer = d.reviewer, fix_asked = true }
    end
    if p == "opening PR" then
        return { step = "pr", pr_tried = true, rounds = {}, fixer = d.fixer, reviewer = d.reviewer }
    end
    if p == "cleaning up" then
        return { step = "cleanup" }
    end
    return nil, "it stopped in phase " .. tostring(p)
end

-- On load: every dispatch still under way whose job is gone (failed by the crash-loop guard,
-- lost with a damaged job store, ended by an older version) goes on in a new job, or waits for
-- the user with a note. A dispatch whose job still runs was resumed by H7 itself.
local function recover()
    for _, d in all(nil) do
        if running(d) then
            local j = nil
            if d.job then
                local ok, got = pcall(h7.job.get, d.job)
                j = if ok then got else nil
            end
            if j == nil or j.status ~= "running" then
                local state, why = resume_state(d)
                if state ~= nil and (d.recovered or 0) >= 2 then
                    state, why = nil, "it was recovered twice already"
                end
                if state == nil then
                    needs_you(d, "its job is gone and it cannot go on: " .. tostring(why))
                else
                    local body = d.title
                    if d.issue_number then
                        local ok, got = pcall(fetch_issue, d.root, { number = d.issue_number, url = d.issue_url }, d.slug)
                        if ok and got.body ~= "" then
                            body = got.body
                        end
                    end
                    local ok, id = pcall(h7.job.start, "dispatch", {
                        repo_id = d.repo_id,
                        id = d.id,
                        issue_body = body,
                        resume = state,
                    }, { key = key(d) })
                    if ok then
                        set(d, { job = id, recovered = (d.recovered or 0) + 1 })
                        say(d, string.format("its job was gone: going on from %s", state.step))
                    else
                        h7.log.error(d.id .. " · cannot recover: " .. message_of(id))
                    end
                end
            end
        end
    end
end

-- After H7 resumed the jobs it still had (it does so right after the load).
h7.after(3000, function()
    h7.task.spawn(function()
        local ok, e = pcall(recover)
        if not ok then
            h7.log.error("recovering dispatches: " .. message_of(e))
        end
    end, { name = "dispatch: recover", timeout = 10 * 60000 })
end)

----------------------------------------------------------------------------------------------
-- Starting one

local function start(ctx, issue, slug: string?)
    local repo = if slug then ensure_clone(slug) else repo_of(ctx.cwd)
    local d = {
        repo_id = repo.id,
        root = repo.root,
        slug = slug,
        origin = ctx.session,
        started = h7.now(),
        round = 0,
        phase = "starting",
    }
    if issue.kind == "github" then
        local got = fetch_issue(repo.root, issue, slug)
        d.issue_number, d.issue_url, d.title, d.issue_body = got.number, got.url, got.title, got.body
    else
        -- A report in the user's words: the job triages it and files the issue.
        d.title, d.issue_body, d.triage = issue.title, text.cut(issue.body, 16000), true
    end
    d.base, d.start = integration_base(repo.root)
    local setting = h7.settings.get("backend")
    d.backend = if type(setting) == "string" and setting ~= "" then setting
        else (ctx.backend and ctx.backend.name) or h7.sessions.get(ctx.session).backend
    -- The number is taken last, once nothing above can fail.
    local r = repo_entry(repo.id, repo.root)
    local n = r.next
    r.next = n + 1
    d.n = n
    d.id = "D" .. n
    d.branch = string.format("dispatch/D%d-%s", n, text.slug(d.title))
    d.worktree = string.format("%s/worktrees/%s/D%d", DATA, repo.id, n)
    local body = d.issue_body
    d.issue_body = nil
    r.items[d.id] = d
    save()
    ctxs[key(d)] = ctx
    say(d, "dispatched: " .. text.issue_label(d) .. " → " .. d.branch .. " from " .. d.base .. (if slug then " of " .. slug else ""))
    local ok, job_id = pcall(h7.job.start, "dispatch", {
        repo_id = repo.id,
        id = d.id,
        issue_body = body,
    }, { key = key(d) })
    if not ok then
        set(d, { phase = "failed", note = message_of(job_id), ended = h7.now() })
        error(job_id, 0)
    end
    set(d, { job = job_id })
end

----------------------------------------------------------------------------------------------
-- Listing and cancelling

local function sessions_of(d): string
    local parts = {}
    if d.fixer then
        table.insert(parts, "fixer " .. d.fixer)
    end
    if d.reviewer then
        table.insert(parts, "reviewer " .. d.reviewer)
    end
    return if #parts > 0 then table.concat(parts, ", ") else "no sessions"
end

local function phase_of(d): string
    if (d.phase == "reviewing" or d.phase == "fixing") and (d.round or 0) >= 1 then
        return string.format("%s (round %d)", d.phase, d.round)
    end
    return d.phase
end

local function line_of(d): string
    local parts = {
        d.id,
        text.cut(text.issue_label(d), 60),
        phase_of(d),
        sessions_of(d),
        d.branch,
    }
    if d.pr_url then
        table.insert(parts, d.pr_url)
    end
    table.insert(parts, text.age(h7.now() - (d.started or h7.now())))
    return table.concat(parts, " · ")
end

local function details(d): string
    local lines = {
        string.format("%s · %s", d.id, text.issue_label(d)),
        "phase: " .. phase_of(d) .. (if d.note then " · " .. d.note else ""),
        "sessions: " .. sessions_of(d),
        "branch: " .. d.branch .. " from " .. tostring(d.base) .. (if d.slug then " of " .. d.slug else ""),
        "worktree: " .. d.worktree,
    }
    if d.issue_url then
        table.insert(lines, "issue: " .. d.issue_url)
    end
    if d.pr_url then
        table.insert(lines, "PR: " .. d.pr_url)
    end
    table.insert(lines, "started " .. text.age(h7.now() - (d.started or h7.now())) .. " ago")
    return table.concat(lines, "\n")
end

-- Cancels `d`: stops its job, closes its sessions, removes its worktree.
local function cancel(d, notice)
    if d.phase == "done" or d.phase == "cancelled" or d.phase == "failed" then
        invalid(d.id .. " is already " .. d.phase)
    end
    if d.job then
        pcall(h7.job.cancel, d.job)
    end
    h7.task.spawn(function()
        local note = cleanup(d)
        set(d, { phase = "cancelled", ended = h7.now(), note = if note ~= "" then note else nil })
        notice(d.id .. " · cancelled: sessions closed, worktree removed" .. (if note ~= "" then " · " .. note else ""))
    end, { name = "dispatch: cancel " .. d.id })
end

local function find(ctx, id: string)
    local n = string.match(string.upper(id), "^D(%d+)$")
    if n == nil then
        invalid("not a dispatch number: " .. id .. " (D1, D2, ...)")
    end
    local ok, repo = pcall(current_repo, ctx)
    local d = if ok then get(repo.id, "D" .. n) else nil
    if d == nil then
        -- One started from an issue URL of another repository: found when its number is unique.
        local found = {}
        for _, r in db.repos do
            if r.items["D" .. n] then
                table.insert(found, r.items["D" .. n])
            end
        end
        if #found == 1 then
            return found[1]
        end
        if not ok then
            error(repo, 0)
        end
        invalid("no dispatch D" .. n .. " in this repository")
    end
    return d
end

local function confirm_cancel(d, client)
    h7.ui.pick({
        client = client,
        title = "Cancel " .. d.id .. "? Its sessions close and its worktree goes",
        items = {
            { label = "No", value = "no" },
            { label = "Yes, cancel " .. d.id, value = "yes" },
        },
        on_pick = function(choice, pcx)
            if choice == "yes" then
                local ok, e = pcall(cancel, d, pcx.notice)
                if not ok then
                    pcx.notice(message_of(e), "warn")
                end
            end
        end,
    })
end

local function show_details(d, client)
    local items = {}
    for _, l in string.split(details(d), "\n") do
        table.insert(items, { label = l, value = "info" })
    end
    if live(d.fixer) then
        table.insert(items, { label = "Open the fixer session", hint = d.fixer, value = "fixer" })
    end
    if live(d.reviewer) then
        table.insert(items, { label = "Open the reviewer session", hint = d.reviewer, value = "reviewer" })
    end
    if running(d) or d.phase == "needs you" then
        table.insert(items, { label = "Cancel " .. d.id, hint = "y/n next", value = "cancel" })
    end
    h7.ui.pick({
        client = client,
        title = d.id .. " · " .. text.cut(text.issue_label(d), 60),
        items = items,
        on_pick = function(choice, pcx)
            if choice == "fixer" then
                pcx.switch_session(d.fixer)
            elseif choice == "reviewer" then
                pcx.switch_session(d.reviewer)
            elseif choice == "cancel" then
                confirm_cancel(d, pcx.client or client)
            else
                pcx.notice(details(d))
            end
        end,
    })
end

local function overlay(ctx)
    local ok, repo = pcall(current_repo, ctx)
    local list = all(if ok then repo.id else nil)
    if #list == 0 then
        ctx.notice("no dispatches yet; /dispatch <issue> starts one")
        return
    end
    local items = {}
    for _, d in list do
        table.insert(items, {
            label = string.format("%-4s %s", d.id, text.cut(text.issue_label(d), 50)),
            hint = string.format(
                "%s · %s · %s%s · %s",
                phase_of(d),
                sessions_of(d),
                d.branch,
                if d.pr_number then " · PR #" .. d.pr_number else "",
                text.age(h7.now() - (d.started or h7.now()))
            ),
            value = key(d),
        })
    end
    h7.ui.pick({
        client = ctx.client,
        session = ctx.session,
        title = "Dispatches · Enter for details",
        items = items,
        on_pick = function(value, pcx)
            local rid, id = string.match(tostring(value), "^(%x+)/(D%d+)$")
            local d = rid and get(rid, id)
            if d then
                show_details(d, pcx.client or ctx.client)
            end
        end,
    })
end

local function list_text(ctx): string
    local ok, repo = pcall(current_repo, ctx)
    local list = all(if ok then repo.id else nil)
    if #list == 0 then
        return "no dispatches yet; /dispatch <issue> starts one"
    end
    local lines = {}
    for _, d in list do
        table.insert(lines, line_of(d))
    end
    return table.concat(lines, "\n")
end

h7.command({
    name = "dispatch",
    description = "An issue in, a reviewed pull request out: a fixer and a reviewer in a fresh worktree",
    args = {
        {
            name = "args",
            type = "rest",
            optional = true,
            description = "<issue> (free text, #123, 123 or an issue URL); nothing to list; list; cancel D<n>",
        },
    },
}, function(args, ctx)
    local raw = if type(args) == "table" then args.args or "" else tostring(args or "")
    local input = text.trim(raw)
    if ctx.session == nil then
        invalid("/dispatch needs a session")
    end
    if input == "" then
        return overlay(ctx)
    elseif input == "list" then
        return ctx.notice(list_text(ctx))
    end
    local first, rest = word(input)
    if first == "cancel" and string.match(rest, "^[Dd]%d+$") then
        return cancel(find(ctx, rest), ctx.notice)
    end
    if not h7.has("tunnel") or not h7.has("jobs") then
        invalid("/dispatch needs an h7 with AgentTunnel and durable jobs; update h7")
    end
    local issue = text.parse_issue(input)
    if issue == nil then
        invalid(USAGE)
    end
    local slug = target_slug(ctx, issue)
    if slug == nil then
        repo_of(ctx.cwd) -- not a repository: an error of the command itself
    end
    h7.task.spawn(function()
        local ok, e = pcall(start, ctx, issue, slug)
        if not ok then
            ctx.notice("/dispatch failed: " .. message_of(e), "error")
        end
    end, { name = "dispatch: start", timeout = 10 * 60000 })
end)

----------------------------------------------------------------------------------------------
-- Status and approvals

-- The dispatch a session works for, and its role.
local function dispatch_of(session: string)
    for _, d in all(nil) do
        if running(d) then
            if d.fixer == session then
                return d, "fixer"
            elseif d.reviewer == session then
                return d, "reviewer"
            end
        end
    end
    return nil, nil
end

h7.status(function(sctx)
    local parts = {}
    for _, d in all(nil) do
        if d.origin == sctx.session and running(d) then
            table.insert(parts, d.id .. " " .. phase_of(d))
        end
    end
    local d, role = dispatch_of(sctx.session)
    if d then
        table.insert(parts, role .. " " .. d.id)
    end
    return if #parts > 0 then table.concat(parts, " · ") else nil
end)

-- A fixer or reviewer that wants to run a tool waits for the user in its own session: say so
-- where the user is looking.
h7.on("approval_requested", function(event, hctx)
    local d, role = dispatch_of(hctx.session)
    if d then
        say(d, string.format("the %s (session %s) asks to use %s; switch to it to answer", role, hctx.session, tostring(event.tool)), "warn")
    end
    return nil
end)
