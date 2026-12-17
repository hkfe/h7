-- The folder's git branch at the right end of the top line:
--   h7.dev  fix the login button                          feature/login
-- A detached head shows its commit, short. Outside a repository nothing
-- shows. It looks up from the chat's folder for `.git`: a folder, or in a
-- worktree a file that points at one. It reads again when a chat opens
-- and after every turn (Claude may have switched branches).
--
-- H7 installs this file as <h7-home>/scripts/git/init.luau.

-- What HEAD says: the branch, or the commit, short.
local function from_head(text: string?): string?
  if not text then
    return nil
  end
  text = string.gsub(text, "%s+$", "")
  local ref = string.match(text, "^ref: refs/heads/(.+)$")
  if ref == ".invalid" then
    -- A reftable repository's stub: the real HEAD is in .git/reftable,
    -- which this plugin does not read.
    return nil
  end
  if ref then
    return ref
  end
  local other = string.match(text, "^ref: (.+)$")
  if other then
    return other
  end
  if text ~= "" then
    return string.sub(text, 1, 7)
  end
  return nil
end

-- The branch of the repository `folder` is in, or nil outside one.
local function branch(folder: string): string?
  local dir: string? = folder
  for _ = 1, 64 do
    if not dir then
      return nil
    end
    local git = h7.fs.join(dir, ".git")
    local head = h7.fs.read(h7.fs.join(git, "HEAD"))
    if head then
      return from_head(head)
    end
    -- A worktree's `.git` is a file: "gitdir: <where its HEAD is>".
    local pointer = h7.fs.read(git)
    if pointer then
      local gitdir = string.match(pointer, "gitdir:%s*([^\r\n]+)")
      if gitdir then
        return from_head(h7.fs.read(h7.fs.join(h7.fs.join(dir, gitdir), "HEAD")))
      end
      return nil
    end
    dir = h7.fs.parent(dir)
  end
  return nil
end

-- What each folder shows now, so only a change is sent (and a newly
-- opened chat gets it too).
local shown: { [string]: string } = {}

local function show(ctx, event)
  local session = ctx.session
  if not session then
    return
  end
  local id = session:status().cwd
  local name = branch(id) or ""
  if (shown[id] or "") == name and event.kind ~= "opened" then
    return
  end
  if name == "" and shown[id] == nil then
    return
  end
  shown[id] = name
  ctx.status(if name ~= "" then { { text = name, fg = "t2" } } else "", nil, { slot = "top" })
end

for _, kind in { "opened", "turn_ended" } do
  h7.on(kind, function(event, ctx)
    show(ctx, event)
  end)
end

return { branch = branch }
