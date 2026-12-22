--! permissions: swap
-- /backend [id] [--new]: carry on in this thread with another coding
-- agent, or in a new thread on it.
--
-- `/backend codex` changes the agent under this thread, in place, and
-- `/backend claude` changes it back. The thread keeps its history, title,
-- folder and cost, and the new agent gets the conversation with the next
-- message. Only Claude Code and Codex can do that. H7 says in the thread
-- what was done, so this plugin only speaks up when nothing was.
--
-- `/backend codex --new` (the flag may come first too) opens a new, empty
-- thread on that agent in this thread's folder and shows it; nothing of
-- this chat is carried over. The new thread is named
-- `<this thread's title> · <agent>`. Between Claude Code and Codex it keeps
-- this thread's permission mode (plan mode too), unless approvals are off;
-- an ACP agent names its own modes, so a thread on or from one starts in
-- the agent's default. This thread is kept: it stays in the thread list,
-- and a turn that is running finishes in the background.
--
-- Without an agent it opens a list of them, the current one marked, each
-- saying what choosing it does, and those turned off saying why.
--
-- Agents are turned on in config.toml's [backends].
--
-- H7 installs this file as <h7-home>/scripts/backend/init.luau; edit or
-- remove it there.

local SEP = " · "
local USAGE = "/backend [id] [--new]"

-- The agents a thread can change between in place.
local IN_PLACE = { claude = true, codex = true }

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

-- Whether `backend` is one to change to. If not, says why.
local function usable(session, backend, ctx): boolean
  if backend.id == session:status().backend then
    ctx.notify("already on " .. backend.name)
    return false
  end
  if not backend.enabled then
    ctx.notify(backend.name .. " is off: " .. (backend.why or "turn it on in config.toml's [backends]"), "warn")
    return false
  end
  return true
end

-- An H7 older than this plugin cannot change a thread's agent.
local function can_swap(): boolean
  return h7.api ~= nil and h7.api.has("session.swap")
end

-- Why this thread cannot go on with `backend` in place, or nil.
local function why_not(session, backends, backend): string?
  local current = session:status().backend
  if not IN_PLACE[backend.id] then
    return backend.name .. " cannot take over a thread, only Claude Code and Codex can"
  end
  if not IN_PLACE[current] then
    return "a thread on " .. name_of(backends, current) .. " cannot change its agent, only one on Claude Code or Codex can"
  end
  if not can_swap() then
    return "this H7 cannot change the agent of a thread; update it"
  end
  return nil
end

-- Another agent under this thread. H7 puts a notice in the thread when it
-- is done: only a refusal is told here.
local function swap(session, backends, backend, ctx)
  if not usable(session, backend, ctx) then
    return
  end
  local why = why_not(session, backends, backend)
  if why then
    ctx.notify("backend: " .. why .. ". /backend " .. backend.id .. " --new opens a new, empty thread", "warn")
    return
  end
  -- Awaited, not with a callback: the `ctx` here is of the window that asked,
  -- a callback's is of every window on the thread.
  local result, err = session:swap({ backend = backend.id }):await()
  if not result then
    ctx.notify("backend: " .. err.message, "warn")
  end
end

-- A new, empty thread on another agent, shown in place of this one.
local function open_new(session, backends, backend, ctx)
  if not usable(session, backend, ctx) then
    return
  end
  local status = session:status()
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

-- What the list says beside `backend`: what choosing it does, or why it
-- cannot be chosen.
local function describe(backend, current: boolean, in_place: boolean): string?
  local parts = {}
  if not backend.enabled then
    table.insert(parts, "off: " .. (backend.why or "turn it on in config.toml"))
  elseif not current then
    table.insert(parts, if in_place then "takes over this thread, conversation and all" else "opens a new, empty thread")
  end
  if backend.experimental then
    table.insert(parts, "experimental")
  end
  return if #parts > 0 then table.concat(parts, "; ") else nil
end

-- The agent and the flag in `args`, in any order. The third value is a
-- flag there is none of.
local function parse(args: string): (string, boolean, string?)
  local words = {}
  local new = false
  for word in string.gmatch(args, "%S+") do
    if word == "--new" then
      new = true
    elseif string.match(word, "^%-+%w") then
      return "", false, word
    else
      table.insert(words, word)
    end
  end
  -- A name may have spaces: "Claude Code".
  return table.concat(words, " "), new, nil
end

h7.command("backend", "Carry on in this thread with another coding agent: " .. USAGE, function(args, ctx)
  local session = ctx.session
  if not session then
    ctx.notify("backend: open a thread first", "warn")
    return
  end
  -- An H7 older than this plugin has no agents to choose from.
  if not h7.backends then
    ctx.notify("backend: this H7 cannot switch agents; update it", "warn")
    return
  end
  local wanted, new, unknown = parse(args or "")
  if unknown then
    ctx.notify(
      "backend: unknown flag '" .. unknown .. "'; use " .. USAGE .. ", where --new opens a new, empty thread",
      "warn"
    )
    return
  end
  local backends = h7.backends()
  if wanted ~= "" then
    local backend = find(backends, wanted)
    if not backend then
      ctx.notify("backend: unknown '" .. wanted .. "'; one of " .. ids(backends), "warn")
    elseif new then
      open_new(session, backends, backend, ctx)
    else
      swap(session, backends, backend, ctx)
    end
    return
  end
  local current = session:status().backend
  local options = {}
  -- What each option was said to do is what choosing it does.
  local in_place = {}
  for i, b in backends do
    in_place[i] = not new and why_not(session, backends, b) == nil
    table.insert(options, {
      label = b.name,
      description = describe(b, b.id == current, in_place[i]),
      current = b.id == current,
    })
  end
  ctx.pick(if new then "coding agent for a new thread" else "coding agent", options, function(index, ctx)
    local chosen = if index then backends[index] else nil
    if not chosen then
      return
    end
    if in_place[index] then
      swap(session, backends, chosen, ctx)
    else
      open_new(session, backends, chosen, ctx)
    end
  end)
end)
