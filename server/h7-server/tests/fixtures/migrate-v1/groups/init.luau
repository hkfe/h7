-- Groups: threads grouped by repository (a worktree counts as its main
-- repository), by folder, or by tag. The threads list (ctrl+b) shows a
-- heading per group when there are two or more.
--
--   /group                       how threads are grouped, and this thread's tags
--   /group by repo|folder|tag|none   (kept; /group by default goes back to config)
--   /tag <name>                  tag this thread's chat (/tag -<name> removes it)
--
-- config.toml:
--   [plugins.groups]
--   by = "repo"                  # the default, unless /group by chose another
--
-- Other plugins read the groups through this plugin's module:
--   local groups = h7.require("groups")
--   groups.group_of(info)  --> {key, label} or nil (info: an h7.sessions() entry)
--   groups.tags_of(chat_id) --> {"api", ...}
--   groups.by()            --> "repo" | "folder" | "tag" | "none"
--
-- Tags are kept in this plugin's store, by chat.
--
-- H7 installs this file as <h7-home>/scripts/groups/init.luau; edit or
-- remove it there.

local M = {}

local MODES = { repo = true, folder = true, tag = true, none = true }
-- A folder's repository is looked up again after this long.
local CACHE_MS = 30000
local MAX_TAGS = 8
local MAX_TAG = 32

local mode: string? = nil
local tags: { [string]: { string } } = {}
local repos: { [string]: { at: number, key: string?, label: string? } } = {}
local cached = 0
-- The mode from config.toml, read at most once a second: the threads list
-- asks for every thread on every redraw.
local configured_at, configured = -math.huge, nil

-- Tags and the chosen mode, from the store, once: functions other plugins
-- call read only these tables (the store there would be theirs).
for _, key in h7.store.keys("tags/") do
  local list = h7.store.get(key)
  if type(list) == "table" then
    tags[string.sub(key, 6)] = list
  end
end
do
  local saved = h7.store.get("by")
  if type(saved) == "string" and MODES[saved] then
    mode = saved
  end
end

local function folder(path: string): string
  return string.match(path, "([^/\\]+)[/\\]*$") or path
end

function M.by(): string
  if mode then
    return mode
  end
  local now = h7.now_ms()
  if now - configured_at > 1000 then
    configured_at = now
    local value = h7.config("plugins.groups.by")
    configured = if type(value) == "string" and MODES[value] then value else nil
  end
  return configured or "repo"
end

-- A path with / only and no . or .. parts (a worktree's gitdir may be
-- relative).
function M.tidy(path: string): string
  local parts = {}
  local root = string.match(path, "^%a:[/\\]") or string.match(path, "^[/\\]+") or ""
  root = string.gsub(root, "\\", "/")
  for part in string.gmatch(string.sub(path, #root + 1), "[^/\\]+") do
    if part == ".." then
      if #parts > 0 and parts[#parts] ~= ".." then
        table.remove(parts)
      elseif root == "" then
        table.insert(parts, part)
      end
    elseif part ~= "." then
      table.insert(parts, part)
    end
  end
  return root .. table.concat(parts, "/")
end

-- "github.com/acme/api.git" or "git@github.com:acme/api" -> "acme/api".
-- Never a user, password, query or fragment from the URL.
function M.remote_name(url: string): string?
  url = string.match(url, "^[^?#%s]*") or ""
  local path = string.match(url, "^%a[%w+.-]*://[^/]+/(.+)$")
  if not path and not string.find(url, "://", 1, true) then
    path = string.match(url, "^[^/:]+:(.+)$")
  end
  if not path then
    return nil
  end
  path = string.gsub(path, "^/+", "")
  path = string.gsub(path, "%.git/*$", "")
  path = string.gsub(path, "/+$", "")
  local owner, name = string.match(path, "([^/]+)/([^/]+)$")
  if owner then
    return owner .. "/" .. name
  end
  return if path ~= "" then path else nil
end

-- The repository folder `cwd` is in (a worktree's main one), and its
-- label: the origin remote's owner/name, else the folder's name.
function M.repo_of(cwd: string): (string?, string?)
  local dotgit = h7.fs.find_up(cwd, ".git")
  if not dotgit then
    return nil, nil
  end
  dotgit = M.tidy(dotgit)
  local top = h7.fs.parent(dotgit) or dotgit
  -- A worktree's .git is a file: "gitdir: <main>/.git/worktrees/<name>".
  local text = h7.fs.read(dotgit)
  if text then
    local gitdir = string.match(text, "^gitdir:%s*(.-)%s*$")
    if gitdir then
      gitdir = M.tidy(h7.fs.join(top, gitdir))
      local main = string.match(gitdir, "^(.*)/%.git/worktrees/[^/]+$")
      if main then
        top = main
        dotgit = h7.fs.join(main, ".git")
      end
    end
  end
  local config = h7.fs.read(h7.fs.join(dotgit, "config"))
  local label = nil
  if config then
    local origin = string.match(config, '%[remote "origin"%]([^%[]*)')
    local url = origin and string.match(origin, "url%s*=%s*([^\r\n]+)")
    if url then
      label = M.remote_name((string.gsub(url, "%s+$", "")))
    end
  end
  return top, label or folder(top)
end

local function repo_cached(cwd: string): (string?, string?)
  local now = h7.now_ms()
  local hit = repos[cwd]
  if hit and now - hit.at < CACHE_MS then
    return hit.key, hit.label
  end
  local key, label = M.repo_of(cwd)
  cached += if hit then 0 else 1
  if cached > 256 then
    -- Forget folders not asked about lately (old worktrees).
    for folder, entry in repos do
      if now - entry.at >= CACHE_MS then
        repos[folder] = nil
        cached -= 1
      end
    end
  end
  repos[cwd] = { at = now, key = key, label = label }
  return key, label
end

function M.tags_of(chat_id: string?): { string }
  if not chat_id then
    return {}
  end
  return table.clone(tags[chat_id] or {})
end

-- The group of a thread (an h7.sessions() entry), or nil when grouping is off.
function M.group_of(info): { key: string, label: string }?
  local by = M.by()
  local cwd = info.cwd or ""
  if by == "none" then
    return nil
  elseif cwd == "" and by ~= "tag" then
    return { key = "dir:", label = "no folder" }
  end
  if by == "none" then
    return nil
  elseif by == "tag" then
    local list = M.tags_of(info.chat_id)
    if #list == 0 then
      return { key = "tag:", label = "untagged" }
    end
    return { key = "tag:" .. list[1], label = "#" .. list[1] }
  elseif by == "repo" then
    local top, label = repo_cached(cwd)
    if top then
      return { key = "repo:" .. top, label = label or folder(top) }
    end
  end
  return { key = "dir:" .. cwd, label = folder(cwd) }
end

-- Keeps a chat's tags; false (and nothing changed) when the store refuses.
local function save_tags(chat_id: string, list: { string }): boolean
  if #list == 0 then
    h7.store.delete("tags/" .. chat_id)
    tags[chat_id] = nil
    return true
  end
  if not h7.store.set("tags/" .. chat_id, list) then
    return false
  end
  tags[chat_id] = list
  return true
end

h7.command("group", "How threads are grouped: /group by repo|folder|tag|none", function(args, ctx)
  local word = string.match(args or "", "^%s*by%s+(%a+)%s*$")
  if word == "default" then
    mode = nil
    h7.store.delete("by")
    ctx.notify("threads grouped by " .. M.by() .. " (config.toml)")
    return
  end
  if word then
    if not MODES[word] then
      ctx.notify("group: by repo, folder, tag, none or default", "warn")
      return
    end
    if not h7.store.set("by", word) then
      ctx.notify("group: could not keep that (the plugin's store is full)", "warn")
      return
    end
    mode = word
    ctx.notify("threads grouped by " .. word)
    return
  end
  if string.match(args or "", "%S") then
    ctx.notify("group: /group, or /group by repo|folder|tag|none", "warn")
    return
  end
  local text = "threads grouped by " .. M.by()
  local info = if ctx.session then ctx.session:info() else nil
  if info then
    local group = M.group_of(info)
    if group then
      text ..= "; this one: " .. group.label
    end
    local list = M.tags_of(info.chat_id)
    if #list > 0 then
      text ..= "; tags: " .. table.concat(list, ", ")
    end
  end
  ctx.notify(text)
end)

h7.command("tag", "Tag this chat: /tag <name>, /tag -<name> removes it", function(args, ctx)
  local info = if ctx.session then ctx.session:info() else nil
  if not info or not info.chat_id then
    ctx.notify("tag: a chat gets tags after its first message", "warn")
    return
  end
  local word = string.match(args or "", "^%s*(%S+)%s*$")
  local list = M.tags_of(info.chat_id)
  if not word then
    ctx.notify(if #list > 0 then "tags: " .. table.concat(list, ", ") else "no tags: /tag <name>")
    return
  end
  local remove = string.sub(word, 1, 1) == "-"
  local name = string.lower(if remove then string.sub(word, 2) else word)
  name = string.gsub(name, "^#", "")
  if not string.match(name, "^[%w_.-]+$") or #name > MAX_TAG then
    ctx.notify("tag: letters, digits, _ . - only, at most " .. MAX_TAG, "warn")
    return
  end
  local at = table.find(list, name)
  if remove then
    if at then
      table.remove(list, at)
      if not save_tags(info.chat_id, list) then
        ctx.notify("tag: could not keep that", "warn")
        return
      end
    end
    ctx.notify("untagged " .. name)
    return
  end
  if not at then
    if #list >= MAX_TAGS then
      ctx.notify("tag: at most " .. MAX_TAGS .. " tags", "warn")
      return
    end
    table.insert(list, name)
    table.sort(list)
    if not save_tags(info.chat_id, list) then
      ctx.notify("tag: could not keep that (the plugin's store is full)", "warn")
      return
    end
  end
  ctx.notify("tagged " .. name)
end)

return M
