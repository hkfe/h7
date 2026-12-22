--! permissions: run, agents
--! run: git
-- /wt new <branch> [task] checks out a local branch or creates it from
-- HEAD. With a task, it also starts a thread there and opens it here.
-- /wt or /wt list shows this repo's worktrees. Enter opens a live thread.
-- /wt rm <branch> removes a clean worktree once its threads are closed
-- or dormant: no changes, no untracked files (whatever Git's
-- status.showUntrackedFiles says) and no worktree nested inside it.
-- Git keeps the branch if it cannot safely delete it.
-- /wt prune clears Git's records of worktrees that have gone away.
--
-- In config.toml, both settings are optional.
--   [plugins.worktrees]
--   dir = "/path/to/worktrees"  # puts <repo>/<branch> under this folder
--   model = "sonnet"            # model for new threads
-- By default, worktrees go in <repo>.worktrees beside the repo. Slashes
-- in the branch name become dashes in the folder name. A relative dir
-- starts at the chat's folder, or the repo root without a chat.
--
-- H7 installs this file as <h7-home>/scripts/worktrees/init.luau.

local M = {}
local USAGE = "usage: /wt [list] · /wt new <branch> [task...] · /wt rm <branch> · /wt prune"
local COLUMNS = {
  { key = "branch", min = 16, max = 36, flex = true },
  { key = "path", min = 20, flex = true, drop = 1 },
  { key = "thread", min = 12, flex = true },
}

function M.valid_branch(name: string?): boolean
  return type(name) == "string" and #name >= 1 and #name <= 100
    and string.match(name, "^[%w][%w._/-]*$") ~= nil
    and not string.find(name, "..", 1, true)
    and not string.find(name, "//", 1, true)
    and not string.find(name, "/.", 1, true)
    and not string.find(name, ".lock/", 1, true)
    and not string.find(name, "@{", 1, true)
    and name ~= "HEAD"
    and string.sub(name, -1) ~= "/" and string.sub(name, -1) ~= "."
    and string.sub(name, -5) ~= ".lock"
end

local function normalized(path: string): string
  local p = string.gsub(path, "\\", "/")
  return (string.gsub(p, "/+$", ""))
end

function M.path_for(top: string, branch: string, dir: string?): string
  top = normalized(top)
  local base = top .. ".worktrees"
  if dir and dir ~= "" then
    local repo = string.match(top, "[^/]+$") or top
    base = normalized(dir) .. "/" .. repo
  end
  return base .. "/" .. string.gsub(branch, "/", "-")
end

-- Git lists the main worktree first, even when called from a linked one.
-- `-z` output (fields end with NUL) keeps a path with a newline whole;
-- plain lines are read too.
function M.parse_porcelain(text: string)
  local trees = {}
  local tree
  local lines = {}
  if string.find(text, "\0", 1, true) then
    local at = 1
    while at <= #text do
      local stop = string.find(text, "\0", at, true) or (#text + 1)
      if stop > at then
        table.insert(lines, string.sub(text, at, stop - 1))
      end
      at = stop + 1
    end
  else
    for line in string.gmatch(text, "[^\r\n]+") do
      table.insert(lines, line)
    end
  end
  for _, line in lines do
    local key, value = string.match(line, "^(%a+) ?(.*)$")
    if key == "worktree" then
      tree = { path = value, head = "", detached = false, main = #trees == 0 }
      table.insert(trees, tree)
    elseif tree then
      if key == "HEAD" then
        tree.head = value
      elseif key == "branch" then
        tree.branch = string.match(value, "^refs/heads/(.+)$")
      elseif key == "detached" or key == "locked" or key == "prunable" then
        tree[key] = true
      end
    end
  end
  return trees
end

local function setting(key: string): string?
  local value = h7.config("plugins.worktrees." .. key)
  return if type(value) == "string" and value ~= "" then value else nil
end

-- A run's callback keeps the original session, but loses the window.
-- Only switch context to show the result, so Git keeps the chat's cwd.
local function show(caller, draw)
  if caller.window then
    h7.window(caller.window, draw)
  else
    draw(caller)
  end
end

local function notify(caller, text: string, level: string?)
  show(caller, function(ctx)
    ctx.notify(text, level)
  end)
end

local function ok(result): boolean
  return result.error == nil and result.code == 0
end

local function why(result): string
  local text = string.gsub(result.error or result.stderr or "", "%s+$", "")
  return if text ~= "" then text else "git exited with " .. tostring(result.code)
end

-- For steps that can only continue on success.
local function git(caller, args, done)
  local sent, err = pcall(h7.run, { cmd = "git", args = args }, function(result)
    if not ok(result) then
      return notify(caller, why(result), "error")
    end
    done(result.stdout)
  end)
  if not sent then
    notify(caller, tostring(err), "warn")
  end
end

local function start(caller, branch: string, path: string, task: string)
  local message = "worktree " .. branch .. " at " .. path
  if not string.find(task, "%S") then
    return notify(caller, message .. "\nstart a chat there with /wt new <branch> <task> next time")
  end
  h7.agents.start({
    cwd = path,
    prompt = task,
    name = branch,
    model = setting("model"),
  }, function(started)
    show(caller, function(ctx)
      if started.error then
        return ctx.notify(message .. "\ncould not start a thread: " .. started.error, "error")
      end
      ctx.action("open_session", started.session_id)
      ctx.notify(message)
    end)
  end)
end

local function new(caller, branch: string, task: string)
  -- The main repository's folder, also from inside a linked worktree.
  git(caller, { "rev-parse", "--path-format=absolute", "--git-common-dir" }, function(stdout)
    local common = normalized((string.gsub(stdout, "[\r\n]+$", "")))
    local top = string.match(common, "^(.*)/%.git$")
    if not top then
      return notify(caller, "wt: not in a repository with a work tree (" .. common .. ")", "warn")
    end
    local dir = setting("dir")
    if dir then
      local cwd = if caller.session then caller.session:status().cwd else top
      dir = h7.fs.join(cwd, dir)
    end
    local path = M.path_for(top, branch, dir)
    if h7.fs.exists(path) then
      return notify(caller, "already exists: " .. path, "warn")
    end
    local verify = { "rev-parse", "--verify", "--quiet", "refs/heads/" .. branch }
    h7.run({ cmd = "git", args = verify }, function(found)
      -- 0: the branch is there; 1: it is not; anything else is an error.
      if found.error or (found.code ~= 0 and found.code ~= 1) then
        return notify(caller, why(found), "error")
      end
      local add = if ok(found) then { "worktree", "add", path, branch }
        else { "worktree", "add", "-b", branch, path }
      git(caller, add, function()
        start(caller, branch, path, task)
      end)
    end)
  end)
end

-- Git resolves . and .. while H7 can keep them in a thread's cwd.
-- Compare whole folders so a thread in feat-xy never blocks feat-x.
local function folder_key(path: string): string
  local parts = {}
  for part in string.gmatch(path, "[^/\\]+") do
    if part == ".." then
      table.remove(parts)
    elseif part ~= "." then
      table.insert(parts, part)
    end
  end
  local root = if string.match(path, "^[/\\]") then "/" else ""
  -- Case-blind: Windows and macOS folders usually are, and a guard that
  -- matches too much only refuses more.
  return string.lower(root .. table.concat(parts, "/") .. (if #parts > 0 then "/" else ""))
end

local function live_threads()
  local live = {}
  for _, s in h7.sessions() do
    if not s.dormant and s.cwd and s.cwd ~= "" then
      table.insert(live, { folder = folder_key(s.cwd), thread = s })
    end
  end
  return live
end

-- The live thread in worktree `path`: in its folder, else below it, but
-- not in another worktree nested inside it (`trees`: all their paths).
local function live_thread(path: string, live, trees: { string }?)
  local root = folder_key(path)
  local nested = {}
  for _, other in trees or {} do
    local key = folder_key(other)
    if #key > #root and string.sub(key, 1, #root) == root then
      table.insert(nested, key)
    end
  end
  local inside
  for _, entry in live do
    if entry.folder == root then
      return entry.thread
    elseif not inside and string.sub(entry.folder, 1, #root) == root then
      local elsewhere = false
      for _, key in nested do
        elsewhere = elsewhere or string.sub(entry.folder, 1, #key) == key
      end
      if not elsewhere then
        inside = entry.thread
      end
    end
  end
  return inside
end

local function paths(trees): { string }
  local list = {}
  for _, tree in trees do
    table.insert(list, tree.path)
  end
  return list
end

local function thread_name(s): string
  if s then
    if s.name and s.name ~= "" then
      return s.name
    elseif s.background and s.background.name ~= "" then
      return s.background.name
    elseif s.title and s.title ~= "" then
      return s.title
    end
  end
  return "-"
end

local function list(ctx, trees)
  local live = live_threads()
  local all = paths(trees)
  local rows, threads = {}, {}
  for _, tree in trees do
    local branch = tree.branch or ("detached " .. string.sub(tree.head, 1, 7))
    local thread = live_thread(tree.path, live, all)
    threads[tree.path] = thread and thread.session_id
    table.insert(rows, {
      id = tree.path,
      cells = {
        branch = if tree.main then branch .. " (main)" else branch,
        path = tree.path,
        thread = thread_name(thread),
      },
    })
  end
  ctx.list("worktrees", {
    title = "worktrees",
    columns = COLUMNS,
    rows = rows,
    keys = { { "enter", "open thread" }, { "esc", "close" } },
    empty = "no worktrees",
  }, function(key, ctx)
    if key == "close" then
      return
    elseif key == "esc" then
      ctx.close("worktrees")
    elseif key == "enter" and ctx.row and threads[ctx.row] then
      for _, s in h7.sessions() do
        if s.session_id == threads[ctx.row] and not s.dormant then
          ctx.close("worktrees")
          return ctx.action("open_session", s.session_id)
        end
      end
      list(ctx, trees)
    end
  end)
end

local function remove(caller, trees, branch: string)
  for _, tree in trees do
    if tree.branch == branch then
      if tree.main then
        return notify(caller, "cannot remove the main worktree", "warn")
      end
      if live_thread(tree.path, live_threads(), paths(trees)) then
        return notify(caller, branch .. " has a live thread: close it first", "warn")
      end
      -- Git deletes the whole folder, a worktree nested in it included.
      local root = folder_key(tree.path)
      for _, other in trees do
        local key = folder_key(other.path)
        if #key > #root and string.sub(key, 1, #root) == root then
          return notify(caller, branch .. " holds the worktree " .. other.path .. ": remove that first", "warn")
        end
      end
      -- `git worktree remove` checks cleanliness with a plain `git status`,
      -- which skips untracked files under status.showUntrackedFiles=no.
      local status = { "-C", tree.path, "status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none" }
      return git(caller, status, function(stdout)
        if string.find(stdout or "", "%S") then
          return notify(caller, branch .. " has uncommitted or untracked files: commit, stash or delete them first", "warn")
        end
        git(caller, { "worktree", "remove", tree.path }, function()
          h7.run({ cmd = "git", args = { "branch", "-d", branch } }, function(deleted)
            if not ok(deleted) then
              return notify(caller, "removed worktree, kept branch " .. branch .. ": " .. why(deleted))
            end
            notify(caller, "removed worktree and branch " .. branch)
          end)
        end)
      end)
    end
  end
  notify(caller, "no worktree for " .. branch, "warn")
end

h7.command("wt", "Start a thread in a Git worktree, list worktrees or clean them up", function(args, ctx)
  local text = string.match(args or "", "^%s*(.-)%s*$")
  local command, branch, task = string.match(text, "^(%S+)%s+(%S+)%s*(.*)$")
  if text == "prune" then
    git(ctx, { "worktree", "prune" }, function()
      notify(ctx, "worktree prune done")
    end)
  elseif command == "new" and M.valid_branch(branch) then
    new(ctx, branch, string.match(task, '^"(.*)"$') or task)
  elseif text == "" or text == "list" or (command == "rm" and M.valid_branch(branch) and task == "") then
    git(ctx, { "worktree", "list", "--porcelain", "-z" }, function(stdout)
      local trees = M.parse_porcelain(stdout)
      if command == "rm" then
        remove(ctx, trees, branch)
      else
        show(ctx, function(ctx)
          list(ctx, trees)
        end)
      end
    end)
  else
    ctx.notify(USAGE, "warn")
  end
end)

return M
