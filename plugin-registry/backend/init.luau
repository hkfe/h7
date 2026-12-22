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
-- When Claude Code or Codex says that its plan's usage limit is near, or
-- reached, the plugin offers to change the thread to the other one, between
-- turns. The limit is the account's, so one thread asks for all: once when
-- it is near and once when it is reached, until it resets. Nothing changes
-- unless you choose it. There is no offer if the other agent is off or used
-- up as well.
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
-- is done: only a refusal is told here. Whether it was done.
local function swap(session, backends, backend, ctx): boolean
  if not usable(session, backend, ctx) then
    return false
  end
  local why = why_not(session, backends, backend)
  if why then
    ctx.notify("backend: " .. why .. ". /backend " .. backend.id .. " --new opens a new, empty thread", "warn")
    return false
  end
  -- Awaited, not with a callback: the `ctx` here is of the window that asked,
  -- a callback's is of every window on the thread.
  local result, err = session:swap({ backend = backend.id }):await()
  if not result then
    ctx.notify("backend: " .. err.message, "warn")
  end
  return result ~= nil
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

-- A limit a thread's agent spoke of, until the other agent is offered.
type Limit = {
  reached: boolean,
  backend: string,
  used: number?,
  -- When it resets (Unix ms), if the agent said so.
  resets: number?,
  window: string?,
  -- When the agent spoke of it (Unix ms).
  at: number,
  -- The other agent is being asked how much it has left.
  asking: boolean,
}
-- By session:key().
local limits: { [number]: Limit } = {}
-- The threads with an offer that nobody answered yet, by session:key(): how
-- many of the windows that show it are still there, at the least. One that
-- comes later is not shown it, and who leaves is not told.
local open: { [number]: number } = {}

-- An offer that was made, in any thread. They are stored, so neither a
-- restart nor a thread opened again brings the same one back.
type Made = { backend: string, reached: boolean, resets: number?, window: string?, at: number }

local MINUTE = 60 * 1000
-- Reset times this close together are the same reset: they creep.
local SAME_RESET = 5 * MINUTE
-- How long an offer counts for a limit with no reset time: the shortest
-- window of either agent's plans.
local UNDATED = 5 * 60 * MINUTE

local OTHER = { claude = "codex", codex = "claude" }
-- Who gets the conversation.
local PROVIDER = { claude = "Anthropic", codex = "OpenAI" }

-- The offers made for limits that have not reset since.
local function offers_made(): { Made }
  local out = {}
  for _, made in h7.store.get("offers") or {} do
    local ends = if made.resets then made.resets + SAME_RESET else made.at + UNDATED
    if h7.now_ms() < ends then
      table.insert(out, made)
    end
  end
  return out
end

-- Whether some thread offered this already. What an agent left out does not
-- tell two limits apart. Once it is reached, that it is near is no news.
local function was_offered(limit: Limit): boolean
  for _, made in offers_made() do
    if
      made.backend == limit.backend
      and (made.reached or not limit.reached)
      and (not made.window or not limit.window or made.window == limit.window)
      and (not made.resets or not limit.resets or math.abs(made.resets - limit.resets) < SAME_RESET)
    then
      return true
    end
  end
  return false
end

-- Forgets the offers for which `gone` holds.
local function forget_offers(gone: (Made) -> boolean)
  local all = offers_made()
  local kept = {}
  for _, made in all do
    if not gone(made) then
      table.insert(kept, made)
    end
  end
  if #kept < #all then
    h7.store.set("offers", kept)
  end
end

local function note_offer(limit: Limit)
  local all = offers_made()
  table.insert(all, {
    backend = limit.backend,
    reached = limit.reached,
    resets = limit.resets,
    window = limit.window,
    at = h7.now_ms(),
  })
  h7.store.set("offers", all)
end

local function percent(used: number): string
  return string.format("%d%%", math.floor(used + 0.5))
end

local function over(limit: Limit): boolean
  return (limit.resets or limit.at + UNDATED) <= h7.now_ms()
end

-- Whether the agent itself answered the turn that ended with `event`. Claude
-- Code answers some commands without asking the model: no token of output.
local function answered(event): boolean
  local usage = event.usage
  return not event.is_error and not (type(usage) == "table" and usage.output_tokens == 0)
end

-- The agent of `session` answered a turn: a limit it had reached before, and
-- did not say the end of, is over.
local function went_through(session, event)
  local backend = session:status().backend
  local limit = limits[session:key()]
  if limit and limit.backend == backend and limit.reached and not limit.resets then
    limits[session:key()] = nil
  end
  local began = (event.at_ms or h7.now_ms()) - (event.duration_ms or 0)
  forget_offers(function(made)
    return made.backend == backend and made.reached and not made.resets and made.at < began
  end)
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

-- Whether the offer can be made now: somebody sees the thread, and H7 would
-- not refuse the change because something still runs.
local function ready(session): boolean
  local info = session:info()
  if not info or info.attached_clients == 0 or info.waiting or session:status().busy then
    return false
  end
  for _, agent in session:agents() do
    if agent.state == "running" or agent.state == "waiting" then
      return false
    end
  end
  return true
end

-- Offers the other agent for a limit this thread heard of, if there is one.
-- One that cannot be offered yet stays for the end of a turn, for the next
-- window that opens the thread, or for the answer to the offer before it.
local function offer(session)
  local key = session:key()
  local limit = limits[key]
  if not limit or limit.asking or open[key] or not ready(session) then
    return
  end
  local backends = h7.backends()
  local other = find(backends, OTHER[limit.backend] or "")
  -- Changed by hand meanwhile, reset, or another thread was quicker.
  local function void(): boolean
    return session:status().backend ~= limit.backend or over(limit) or was_offered(limit)
  end
  -- In a folder where the other agent may not start there is nothing to
  -- offer: another thread may ask.
  if
    void()
    or not other
    or not other.enabled
    or why_not(session, backends, other)
    or session:swap_refusal(other.id)
  then
    limits[key] = nil
    return
  end
  limit.asking = true
  local usage = h7.backend_usage(other.id):await()
  limit.asking = false
  -- The agent said more meanwhile, which is offered instead, or the user
  -- sent a message.
  if limits[key] ~= limit or open[key] or not ready(session) then
    return
  end
  limits[key] = nil
  local left = if usage and usage.used_percent then 100 - usage.used_percent else nil
  if void() or (usage and usage.state == "reached") or (left and left <= 0) then
    return
  end
  note_offer(limit)
  local info = session:info()
  open[key] = math.max(1, if info then info.attached_clients else 1)
  local name = name_of(backends, limit.backend)
  -- The title is shown in full however long it is, a description is not:
  -- where the conversation goes must be in the title.
  local title = said(limit, name)
    .. ". Switch this thread to "
    .. other.name
    .. "? Your next message then sends the conversation to "
    .. PROVIDER[other.id]
    .. "."
  h7.with(session, function(ctx)
    -- Staying comes first: a stray enter must change nothing.
    ctx.pick(title, {
      { label = "Stay on " .. name },
      {
        label = "Switch to " .. other.name,
        description = if left then percent(left) .. " of its limit left" else nil,
      },
    }, function(index, ctx)
      open[key] = nil
      -- The offer may have been open for long. Changed by hand since, there
      -- is nothing left to do.
      if index == 2 and session:status().backend == limit.backend then
        if limit.resets and over(limit) then
          ctx.notify(
            "backend: "
              .. name
              .. "'s limit has reset meanwhile, so nothing was changed. /backend "
              .. other.id
              .. " changes the agent all the same"
          )
        else
          limits[key] = nil
          if not swap(session, h7.backends(), other, ctx) then
            -- Refused: another thread may still offer it.
            forget_offers(function(made)
              return made.backend == limit.backend
                and made.reached == limit.reached
                and made.resets == limit.resets
                and made.window == limit.window
            end)
          end
        end
        return
      end
      -- The limit may have been reached while the warning was open.
      offer(session)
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
        at = event.at_ms or h7.now_ms(),
        asking = false,
      }
      offer(ctx.session)
    end)
  end
  h7.on("turn_ended", function(event, ctx)
    if answered(event) then
      went_through(ctx.session, event)
    end
    offer(ctx.session)
  end)
  -- An agent may exit at its limit in place of ending the turn.
  h7.on("ended", function(_, ctx)
    if ctx.session then
      offer(ctx.session)
    end
  end)
  h7.on("attached", function(_, ctx)
    local info = ctx.session:info()
    -- The first window on the thread: an offer the last one left without an
    -- answer is gone, and must not hold back the next.
    if info and info.attached_clients <= 1 then
      open[ctx.session:key()] = nil
    end
    offer(ctx.session)
  end)
  -- Once every window that shows the offer may have left, nobody can answer
  -- it: it does not hold back the next any more.
  h7.on("detached", function(_, ctx)
    local key = ctx.session:key()
    local windows = open[key]
    if not windows then
      return
    end
    open[key] = if windows > 1 then windows - 1 else nil
    offer(ctx.session)
  end)
  h7.on("closed", function(_, ctx)
    if ctx.session then
      limits[ctx.session:key()] = nil
      open[ctx.session:key()] = nil
    end
  end)
end
