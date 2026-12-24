-- /backend [id]: carry on in this folder with another coding agent
-- (claude, codex, gemini, opencode, or one config.toml names).
--
-- Without an argument it opens a list of the agents, the current one
-- marked and those turned off saying why; `/backend codex` switches at
-- once. Switching opens a new, empty thread on that agent in this
-- thread's folder and shows it; nothing of this chat is carried over.
-- The new thread is named `<this thread's title> · <agent>`. Between
-- Claude Code and Codex it keeps this thread's permission mode (plan
-- mode too), unless approvals are off; an ACP agent names its own modes,
-- so a thread on or from one starts in the agent's default. This thread
-- is kept: it stays in the thread list, and a turn that is running
-- finishes in the background.
--
-- Agents are turned on in config.toml's [backends].
--
-- H7 installs this file as <h7-home>/scripts/backend/init.luau; edit or
-- remove it there.

local SEP = " · "

-- The last part of a folder path, either separator.
local function folder_name(cwd: string): string
  return string.match(cwd, "([^/\\]+)[/\\]*$") or cwd
end

-- The backend `wanted` is, by id or name, ignoring case, else nil.
local function find(backends, wanted: string)
  local lower = string.lower(wanted)
  for _, b in backends do
    if string.lower(b.id) == lower or string.lower(b.name) == lower then
      return b
    end
  end
  return nil
end

local function ids(backends): string
  local out = {}
  for _, b in backends do
    table.insert(out, b.id)
  end
  return table.concat(out, ", ")
end

local function name_of(backends, id: string): string
  local b = find(backends, id)
  return if b then b.name else id
end

-- The new thread's name: this thread's title, or its folder's name, with
-- the agent after it. A title that already ends with an agent (from an
-- earlier switch) loses that one first.
local function thread_name(session, backends, backend): string
  local info = session:info()
  local base = if info and info.title ~= "" then info.title else folder_name(session:status().cwd)
  for _, b in backends do
    local tail = SEP .. b.name
    if #base > #tail and string.sub(base, -#tail) == tail then
      base = string.sub(base, 1, #base - #tail)
      break
    end
  end
  return base .. SEP .. backend.name
end

local function switch(session, backends, backend, ctx)
  local status = session:status()
  if backend.id == status.backend then
    ctx.notify("already on " .. backend.name)
    return
  end
  if not backend.enabled then
    ctx.notify(backend.name .. " is off: " .. (backend.why or "turn it on in config.toml's [backends]"), "warn")
    return
  end
  local result = session:new_thread({ backend = backend.id, name = thread_name(session, backends, backend) })
  if result.error then
    ctx.notify("backend: " .. result.error, "warn")
    return
  end
  ctx.action("open_session", result.session_id)
  local previous = name_of(backends, status.backend)
  if status.busy then
    ctx.notify(previous .. " keeps working in the background; that chat stays in the thread list")
  else
    ctx.notify("now on " .. backend.name .. "; the " .. previous .. " chat stays in the thread list")
  end
end

local function describe(backend): string?
  local parts = {}
  if not backend.enabled then
    table.insert(parts, "off: " .. (backend.why or "turn it on in config.toml"))
  end
  if backend.experimental then
    table.insert(parts, "experimental")
  end
  return if #parts > 0 then table.concat(parts, "; ") else nil
end

h7.command("backend", "Carry on in this folder with another coding agent: /backend [id]", function(args, ctx)
  local session = ctx.session
  if not session then
    ctx.notify("backend: open a thread first", "warn")
    return
  end
  -- An H7 older than this plugin has no way to start one.
  if not h7.backends then
    ctx.notify("backend: this H7 cannot switch agents; update it", "warn")
    return
  end
  local backends = h7.backends()
  local wanted = string.match(args or "", "^%s*(.-)%s*$")
  if wanted ~= "" then
    local backend = find(backends, wanted)
    if not backend then
      ctx.notify("backend: unknown '" .. wanted .. "'; one of " .. ids(backends), "warn")
      return
    end
    switch(session, backends, backend, ctx)
    return
  end
  local current = session:status().backend
  local options = {}
  for _, b in backends do
    table.insert(options, { label = b.name, description = describe(b), current = b.id == current })
  end
  ctx.pick("coding agent", options, function(index, ctx)
    local chosen = if index then backends[index] else nil
    if chosen then
      switch(session, backends, chosen, ctx)
    end
  end)
end)
