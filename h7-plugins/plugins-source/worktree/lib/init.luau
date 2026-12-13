-- @worktree: git worktrees kept by H7 under one folder of the main repository.
--
-- Library code: it runs in the state of the plugin that requires it, with that plugin's grants
-- (it needs exec = ["git"]). The worktree plugin's commands use it, and so do fanout and any
-- plugin that declares worktree under [dependencies]:
--
--     local wt = require("@worktree")
--     local repo = wt.repo(ctx.cwd)
--     local tree = wt.create(repo, "try-1", { base = "main" })
--
-- Names are checked before any path or git argument is built from them, every git call gets its
-- arguments as separate argv entries (never a shell string), and user values follow `--` or
-- `--end-of-options` wherever git accepts it. Only worktrees inside the repository's worktree
-- folder are ever listed, merged or removed.

local M = {}

M.DEFAULT_LOCATION = ".h7/worktrees"
M.NAME_PATTERN = "^[a-z0-9][a-z0-9._-]*$"
M.NAME_MAX = 48

local WINDOWS = h7.platform.os == "windows"
local GIT_TIMEOUT = 60000

local function fail(message: string, code: string?): never
    error({ code = code or "failed", message = message }, 0)
end
M.fail = fail

local function trim(text: string): string
    return (string.gsub(text, "%s+$", ""))
end

-- Paths as git prints them, with `/` separators and no trailing slash; lower case on Windows,
-- where paths are compared without case.
local function norm(path: string): string
    local p = string.gsub(path, "\\", "/")
    p = string.gsub(p, "(.)/+$", "%1")
    if WINDOWS then
        p = string.lower(p)
    end
    return p
end
M.norm = norm

local function inside(child: string, parent: string): boolean
    local c, p = norm(child), norm(parent)
    return string.sub(c, 1, #p + 1) == p .. "/"
end
M.inside = inside

-- A short, stable id of a repository (FNV-1a of its normalised root), for session labels.
function M.repo_id(root: string): string
    local text = norm(root)
    local hash = 2166136261
    for i = 1, #text do
        hash = bit32.bxor(hash, string.byte(text, i))
        hash = (hash * 16777619) % 4294967296
    end
    return string.format("%08x", hash)
end

----------------------------------------------------------------------------------------------
-- git

-- Runs git; returns the result whatever its exit code. Raises when git cannot run.
local function run(cwd: string, args: { string }, timeout: number?)
    local ok, r = pcall(h7.exec, "git", args, { cwd = cwd, timeout = timeout or GIT_TIMEOUT })
    if not ok then
        local message = if type(r) == "table" then r.message else tostring(r)
        fail("cannot run git: " .. tostring(message))
    end
    if r.timed_out then
        fail("git " .. args[1] .. " timed out")
    end
    return r
end
M.run = run

local function first_line(text: string): string
    local line = string.match(text, "^%s*([^\r\n]+)") or ""
    return line
end

-- Runs git and returns its trimmed stdout; raises with git's own message on failure.
local function git(cwd: string, args: { string }, timeout: number?): string
    local r = run(cwd, args, timeout)
    if r.code ~= 0 then
        local why = first_line(r.stderr)
        if why == "" then
            why = first_line(r.stdout)
        end
        fail("git " .. args[1] .. ": " .. (if why ~= "" then why else "exit " .. tostring(r.code)))
    end
    return trim(r.stdout)
end
M.git = git

-- Whether git exits with 0.
local function succeeds(cwd: string, args: { string }): boolean
    return run(cwd, args).code == 0
end

----------------------------------------------------------------------------------------------
-- Names and locations

-- Raises unless `name` can be a worktree folder and a branch: checked before anything is built
-- from it.
function M.check_name(name: any): string
    if type(name) ~= "string" or name == "" then
        fail("a worktree name is required", "invalid_argument")
    end
    if #name > M.NAME_MAX or not string.match(name, M.NAME_PATTERN) then
        fail(
            string.format(
                "%q is not a worktree name: 1 to %d characters of a-z, 0-9, '.', '_' and '-', starting with a letter or digit",
                name,
                M.NAME_MAX
            ),
            "invalid_argument"
        )
    end
    if string.find(name, "..", 1, true) or string.sub(name, -1) == "." or string.sub(name, -5) == ".lock" then
        fail(string.format("%q is not a worktree name: no '..', and no '.' or '.lock' at the end", name), "invalid_argument")
    end
    return name
end

-- Raises unless `location` is a plain relative folder (no `..`, no root, no drive).
function M.check_location(location: any): string
    if type(location) ~= "string" or location == "" then
        return M.DEFAULT_LOCATION
    end
    local l = string.gsub(location, "\\", "/")
    l = string.gsub(l, "/+$", "")
    if string.match(l, "^/") or string.match(l, "^%a:") or string.match(l, "^~") then
        fail("the worktree location must be relative to the repository: " .. location, "invalid_argument")
    end
    for part in string.gmatch(l, "[^/]+") do
        if part == ".." or part == "." or part == ".git" then
            fail("the worktree location cannot contain '.', '..' or '.git': " .. location, "invalid_argument")
        end
    end
    return l
end

-- The repository of `cwd`: `{ root, top, dir, id, current }`. `root` is the main worktree (the
-- one that holds `.git`), `top` the worktree `cwd` is in, `dir` the folder H7's worktrees go in,
-- `current` the main worktree's branch (nil when detached).
function M.repo(cwd: string?, location: string?)
    if type(cwd) ~= "string" or cwd == "" then
        fail("this session has no folder", "invalid_argument")
    end
    local probe = run(cwd, { "rev-parse", "--show-toplevel" })
    if probe.code ~= 0 then
        fail("not a git repository: " .. cwd, "invalid_argument")
    end
    local top = trim(probe.stdout)
    local common = git(cwd, { "rev-parse", "--path-format=absolute", "--git-common-dir" })
    common = string.gsub(common, "\\", "/")
    local root = string.match(common, "^(.*)/%.git$")
    if root == nil then
        fail("a bare repository or a separate git dir is not supported: " .. common)
    end
    local folder = M.check_location(location)
    local current = run(root, { "symbolic-ref", "--quiet", "--short", "HEAD" })
    return {
        root = root,
        top = top,
        dir = root .. "/" .. folder,
        location = folder,
        id = M.repo_id(root),
        current = if current.code == 0 then trim(current.stdout) else nil,
    }
end

----------------------------------------------------------------------------------------------
-- Listing

local function parse_porcelain(text: string)
    local out, item = {}, nil
    for _, line in string.split(text, "\n") do
        line = string.gsub(line, "\r$", "")
        local path = string.match(line, "^worktree (.+)$")
        if path then
            item = { path = path }
            table.insert(out, item)
        elseif item then
            local head = string.match(line, "^HEAD (%x+)$")
            local branch = string.match(line, "^branch refs/heads/(.+)$")
            if head then
                item.head = head
            elseif branch then
                item.branch = branch
            elseif line == "detached" then
                item.detached = true
            elseif string.match(line, "^locked") then
                item.locked = true
            elseif string.match(line, "^prunable") then
                item.prunable = true
            end
        end
    end
    return out
end

-- The base a worktree's branch was made from, as /wt new recorded it.
local function base_of(repo, branch: string?): string?
    if branch == nil then
        return nil
    end
    local r = run(repo.root, { "config", "--get", "branch." .. branch .. ".h7-base" })
    if r.code ~= 0 then
        return nil
    end
    local base = trim(r.stdout)
    return if base ~= "" then base else nil
end

-- `{ ahead, behind }` of `branch` against `base`, or nil when either is unknown.
local function counts(repo, base: string?, branch: string?)
    if base == nil or branch == nil then
        return nil
    end
    local r = run(repo.root, { "rev-list", "--left-right", "--count", base .. "..." .. branch, "--" })
    if r.code ~= 0 then
        return nil
    end
    local behind, ahead = string.match(r.stdout, "(%d+)%s+(%d+)")
    if not behind then
        return nil
    end
    return { ahead = tonumber(ahead), behind = tonumber(behind) }
end

-- Whether the worktree has uncommitted changes (untracked files count).
function M.dirty(path: string): boolean
    local r = run(path, { "status", "--porcelain" })
    return r.code ~= 0 or trim(r.stdout) ~= ""
end

-- Every worktree in the repository's worktree folder, by name. With `details`, each also has
-- `dirty`, `ahead` and `behind` (more git calls).
function M.list(repo, details: boolean?)
    local text = git(repo.root, { "worktree", "list", "--porcelain" })
    local out = {}
    for _, item in parse_porcelain(text) do
        local name = string.match(string.gsub(item.path, "\\", "/"), "([^/]+)$")
        local ok = name ~= nil and pcall(M.check_name, name)
        if ok and norm(item.path) == norm(repo.dir .. "/" .. name) then
            item.name = name
            item.base = base_of(repo, item.branch)
            if details then
                item.missing = item.prunable == true
                item.dirty = not item.missing and M.dirty(item.path)
                local c = counts(repo, item.base, item.branch)
                if c then
                    item.ahead, item.behind = c.ahead, c.behind
                end
            end
            table.insert(out, item)
        end
    end
    table.sort(out, function(a, b)
        return a.name < b.name
    end)
    return out
end

-- The worktree `name` from the repository's worktree folder; raises when there is none.
function M.get(repo, name: string, details: boolean?)
    M.check_name(name)
    for _, item in M.list(repo, details) do
        if item.name == name then
            return item
        end
    end
    fail("no worktree named " .. name .. " in " .. repo.location, "not_found")
end

----------------------------------------------------------------------------------------------
-- Changes

-- Checks that `name` can be made from `opts.base` (a ref; default the main worktree's branch,
-- else its HEAD) and returns the base. Fast: a command can call it before going to the
-- background.
function M.prepare(repo, name: string, opts): string
    opts = opts or {}
    M.check_name(name)
    if not succeeds(repo.root, { "check-ref-format", "--branch", name }) then
        fail(name .. " is not a valid branch name", "invalid_argument")
    end
    local path = repo.dir .. "/" .. name
    if not inside(path, repo.root) then
        fail("the worktree folder is outside the repository", "invalid_argument")
    end
    if succeeds(repo.root, { "show-ref", "--verify", "--quiet", "refs/heads/" .. name }) then
        fail("a branch named " .. name .. " already exists", "invalid_argument")
    end
    for _, item in M.list(repo) do
        if item.name == name then
            fail("a worktree named " .. name .. " already exists", "invalid_argument")
        end
    end
    local base = opts.base
    if base ~= nil then
        if type(base) ~= "string" or base == "" or string.match(base, "^%-") or string.find(base, "%s") then
            fail("not a valid base: " .. tostring(base), "invalid_argument")
        end
        if not succeeds(repo.root, { "rev-parse", "--verify", "--quiet", "--end-of-options", base .. "^{commit}" }) then
            fail("no commit named " .. base, "invalid_argument")
        end
    else
        base = repo.current or git(repo.root, { "rev-parse", "--verify", "HEAD" })
    end
    return base
end

-- Makes `<repo.dir>/<name>` on a new branch `name` from `opts.base` (see M.prepare). Returns the
-- new worktree as M.get does.
function M.create(repo, name: string, opts)
    opts = opts or {}
    local base = M.prepare(repo, name, opts)
    local path = repo.dir .. "/" .. name
    git(repo.root, { "worktree", "add", "-b", name, "--", path, base }, opts.timeout or 10 * 60000)
    -- The worktree folder is ignored by the main worktree's `git status`; best effort.
    pcall(h7.fs.write, repo.dir .. "/.gitignore", "# Made by the H7 worktree plugin.\n*\n")
    pcall(git, repo.root, { "config", "branch." .. name .. ".h7-base", base })
    return M.get(repo, name)
end

-- `git diff --stat` of the worktree against its base (committed and uncommitted work), as text.
function M.diffstat(repo, name: string): string
    local item = M.get(repo, name)
    local base = item.base or repo.current or "HEAD"
    local fork = run(item.path, { "merge-base", "--end-of-options", base, "HEAD" })
    local from = if fork.code == 0 then trim(fork.stdout) else base
    return git(item.path, { "diff", "--stat", "--end-of-options", from, "--" })
end

-- The full diff of the worktree against its base (committed and uncommitted, untracked files
-- left out), cut to `limit` bytes.
function M.diff(repo, name: string, limit: number?): string
    local item = M.get(repo, name)
    local base = item.base or repo.current or "HEAD"
    local fork = run(item.path, { "merge-base", "--end-of-options", base, "HEAD" })
    local from = if fork.code == 0 then trim(fork.stdout) else base
    local text = git(item.path, { "diff", "--end-of-options", from, "--" })
    if limit and #text > limit then
        text = string.sub(text, 1, limit) .. "\n[diff cut at " .. limit .. " bytes]"
    end
    return text
end

-- Merges the worktree's branch into its base, in the main worktree, which must have the base
-- checked out and no uncommitted changes. `opts.rebase` rebases the branch onto the base first
-- and fast-forwards. Returns a one-line summary.
function M.merge(repo, name: string, opts)
    opts = opts or {}
    local item = M.get(repo, name, true)
    if item.branch == nil then
        fail(name .. " is not on a branch", "invalid_argument")
    end
    if item.dirty then
        fail(name .. " has uncommitted changes; commit or stash them first", "invalid_argument")
    end
    local base = item.base or repo.current
    if base == nil then
        fail("no base branch is known for " .. name, "invalid_argument")
    end
    if not succeeds(repo.root, { "show-ref", "--verify", "--quiet", "refs/heads/" .. base }) then
        fail(name .. "'s base " .. base .. " is not a branch; merge it by hand", "invalid_argument")
    end
    if repo.current ~= base then
        fail(
            string.format("the main worktree is on %s, not on %s; check out %s there first", tostring(repo.current or "a detached HEAD"), base, base),
            "invalid_argument"
        )
    end
    local main = run(repo.root, { "status", "--porcelain", "--untracked-files=no" })
    if main.code ~= 0 or trim(main.stdout) ~= "" then
        fail("the main worktree has uncommitted changes; commit or stash them first", "invalid_argument")
    end
    if item.ahead == 0 then
        return name .. " has nothing to merge into " .. base
    end
    if opts.rebase then
        local r = run(item.path, { "rebase", "--end-of-options", base }, 10 * 60000)
        if r.code ~= 0 then
            run(item.path, { "rebase", "--abort" })
            fail("rebasing " .. name .. " onto " .. base .. " stopped on a conflict; nothing changed")
        end
        git(repo.root, { "merge", "--ff-only", "--end-of-options", item.branch })
    else
        local r = run(repo.root, { "merge", "--no-edit", "--end-of-options", item.branch }, 10 * 60000)
        if r.code ~= 0 then
            run(repo.root, { "merge", "--abort" })
            local why = first_line(r.stdout .. "\n" .. r.stderr)
            fail("merging " .. name .. " into " .. base .. " failed (" .. why .. "); nothing changed")
        end
    end
    local commits = item.ahead or 0
    return string.format(
        "merged %s into %s (%d commit%s%s)",
        name,
        base,
        commits,
        if commits == 1 then "" else "s",
        if opts.rebase then ", rebased" else ""
    )
end

-- Why `item` (from M.list with details) cannot be removed without force, or nil.
function M.unsafe(item): string?
    if item.missing then
        return nil
    end
    if item.dirty then
        return "it has uncommitted changes"
    end
    if item.ahead == nil then
        return "its base is unknown, so it may hold unmerged commits"
    end
    if item.ahead > 0 then
        return string.format("it has %d commit%s not in %s", item.ahead, if item.ahead == 1 then "" else "s", item.base)
    end
    return nil
end

-- Removes the worktree and its branch. Without `opts.force` it refuses when M.unsafe says why.
function M.remove(repo, name: string, opts)
    opts = opts or {}
    local item = M.get(repo, name, true)
    local why = M.unsafe(item)
    if why and not opts.force then
        fail(name .. " was not removed: " .. why, "invalid_argument")
    end
    if item.missing then
        git(repo.root, { "worktree", "prune" })
    else
        local args = { "worktree", "remove" }
        if opts.force then
            table.insert(args, "--force")
        end
        table.insert(args, "--")
        table.insert(args, item.path)
        git(repo.root, args)
    end
    if item.branch then
        local r = run(repo.root, { "branch", if opts.force then "-D" else "-d", "--", item.branch })
        if r.code ~= 0 then
            return "removed " .. name .. "; kept its branch (" .. first_line(r.stderr) .. ")"
        end
    end
    return "removed " .. name
end

return M
