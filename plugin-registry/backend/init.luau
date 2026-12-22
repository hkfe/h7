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
-- When Claude Code or Codex says that its plan's usage limit is near, or
-- reached, the plugin offers to carry on with the other one, between turns:
-- once for each, in a window of the limit. Nothing changes unless you choose
-- it. There is no offer if the other agent is off or used up as well.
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
  session:swap({ backend = backend.id }, function(result, ctx)
    if result.error then
      ctx.notify("backend: " .. result.error, "warn")
    end
  end)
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

-- A limit a thread's agent spoke of, until it was offered to change it.
type Limit = {
  reached: boolean,
  backend: string,
  used: number?,
  resets: number?,
  window: string?,
  -- The other agent is being asked how much it has left.
  asking: boolean,
}
-- By session:key().
local limits: { [number]: Limit } = {}

local OTHER = { claude = "codex", codex = "claude" }

local function percent(used: number): string
  return string.format("%d%%", math.floor(used + 0.5))
end

local function over(limit: Limit): boolean
  return limit.resets ~= nil and limit.resets <= h7.now_ms()
end

-- "Claude Code has used 91% of its 5-hour limit (resets at 13:05)".
local function said(limit: Limit, name: string): string
  local windows = { five_hour = "5-hour limit", seven_day = "weekly limit" }
  local what = windows[limit.window or ""] or "usage limit"
  local text
  if limit.reached then
    text = name .. " has reached its " .. what
  elseif limit.used then
    text = name .. " has used " .. percent(limit.used) .. " of its " .. what
  else
    text = name .. " is near its " .. what
  end
  if limit.resets then
    local at = math.floor(limit.resets / 1000)
    local today = os.date("%Y-%m-%d", at) == os.date("%Y-%m-%d", math.floor(h7.now_ms() / 1000))
    text ..= " (resets " .. os.date(if today then "at %H:%M" else "on %b %d at %H:%M", at) .. ")"
  end
  return text
end

-- Whether the offer can be made now: a turn is over and somebody sees it.
local function ready(session): boolean
  local info = session:info()
  return info ~= nil and info.attached_clients > 0 and not session:status().busy
end

-- Offers the other agent for a limit this thread heard of, if there is one.
-- One that cannot be offered yet stays for the end of the turn, or for the
-- next window that opens the thread.
local function offer(session)
  local key = session:key()
  local limit = limits[key]
  if not limit or limit.asking or not ready(session) then
    return
  end
  local backends = h7.backends()
  local other = find(backends, OTHER[limit.backend] or "")
  if over(limit) or session:status().backend ~= limit.backend or not other or not other.enabled then
    limits[key] = nil
    return
  end
  limit.asking = true
  local usage = h7.backend_usage(other.id):await()
  limit.asking = false
  -- It said more meanwhile: that is offered instead. Or the user was
  -- quicker, with a message or with /backend.
  if limits[key] ~= limit or not ready(session) then
    return
  end
  limits[key] = nil
  if session:status().backend ~= limit.backend or (usage and usage.state == "reached") then
    return
  end
  local room = ""
  if usage and usage.used_percent then
    room = percent(math.max(0, 100 - usage.used_percent)) .. " of its limit left; "
  end
  local name = name_of(backends, limit.backend)
  h7.with(session, function(ctx)
    -- Staying comes first: a stray enter must change nothing.
    ctx.pick(said(limit, name) .. ". Carry on with " .. other.name .. "?", {
      { label = "Stay on " .. name },
      {
        label = "Carry on with " .. other.name,
        description = room .. "your next message sends it this conversation",
      },
    }, function(index, ctx)
      if index == 2 then
        swap(session, h7.backends(), other, ctx)
      end
    end)
  end)
end

-- An H7 older than this plugin has neither the events nor the question.
if can_swap() and h7.backend_usage then
  for _, kind in { "limit_warning", "limit_reached" } do
    h7.on(kind, function(event, ctx)
      local key = ctx.session:key()
      local known = limits[key]
      local reached = event.kind == "limit_reached"
      -- Of two that wait, the one that stops the user counts.
      if not reached and known and known.reached and known.backend == event.backend and not over(known) then
        return
      end
      limits[key] = {
        reached = reached,
        backend = event.backend,
        used = event.used_percent,
        resets = event.resets_at_ms,
        window = event.window,
        asking = false,
      }
      offer(ctx.session)
    end)
  end
  for _, kind in { "turn_ended", "attached" } do
    h7.on(kind, function(_, ctx)
      offer(ctx.session)
    end)
  end
  h7.on("closed", function(_, ctx)
    if ctx.session then
      limits[ctx.session:key()] = nil
    end
  end)
end
