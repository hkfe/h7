--! permissions: presence
-- discord: what you do in H7, on your Discord profile (Rich Presence).
--
-- Shows the chat (or "Idle"), "Working · 3 agents", "Waiting for
-- approval" or "Idle", the time since the turn or the chat started, and
-- the h7 logo. H7 connects to whichever Discord runs, sends at most one
-- update every 15 s (the latest), retries quietly every 30 s when Discord
-- is not running, and clears it when H7 exits. `/plugin info discord`
-- says how the connection is.
--
-- Privacy, under [discord] in config.toml:
--
--   show_title = false     -- the chat's title (titles can be private)
--   show_folder = false    -- the chat's folder name
--   show_model = true      -- Opus, Sonnet or Haiku, in the logo's tooltip
--   model_images = []      -- model keys your Discord app has as art
--                          -- assets ("opus", "sonnet", "haiku"): shown
--                          -- as the small image
--   client_id = "..."      -- your own Discord app instead of h7.dev's

local MODELS = { "opus", "sonnet", "haiku" }
local NAMES = { opus = "Opus", sonnet = "Sonnet", haiku = "Haiku" }
-- The events that can change what shows.
local HEARD = {
  "opened",
  "user",
  "status",
  "approval_needed",
  "approval_resolved",
  "approval_cancelled",
  "question",
  "turn_ended",
  "agent",
  "ended",
}

local discord = {}

local function setting(key: string, default)
  local value = h7.config("discord." .. key)
  if value == nil then
    return default
  end
  return value
end

-- When each session opened and its turn began, by session key.
local times = {}
-- What was last shown, so the same thing is not sent again.
local last = nil

-- The session's record (title, waiting, model) from the server.
local function record(session)
  local status = session:status()
  local same_folder = nil
  for _, info in h7.sessions() do
    if status.session_id ~= nil and info.chat_id == status.session_id then
      return info
    end
    if same_folder == nil and info.cwd == status.cwd then
      same_folder = info
    end
  end
  return same_folder
end

function discord.family(model: string?): string?
  if model == nil then
    return nil
  end
  local lower = string.lower(model)
  for _, name in MODELS do
    if string.find(lower, name, 1, true) then
      return name
    end
  end
  return nil
end

local function folder_name(cwd: string): string
  return string.match(cwd, "([^/\\]+)[/\\]*$") or cwd
end

local function running_agents(session): number
  local n = 0
  for _, agent in session:agents() do
    if agent.state == "running" then
      n += 1
    end
  end
  return n
end

local function has(list, wanted: string): boolean
  if type(list) ~= "table" then
    return false
  end
  for _, item in list do
    if item == wanted then
      return true
    end
  end
  return false
end

-- What to show for `session` at Unix time `now`, by the privacy settings.
function discord.activity(session, now: number)
  local status = session:status()
  local info = record(session)
  local key = session:key()
  local t = times[key]
  if t == nil then
    t = { opened = now }
    times[key] = t
  end
  local waiting = info ~= nil and info.waiting == true
  local busy = status.busy == true or (info ~= nil and info.busy == true)
  local state
  if waiting then
    state = "Waiting for approval"
  elseif busy then
    local n = running_agents(session)
    if n > 0 then
      state = string.format("Working · %d agent%s", n, if n == 1 then "" else "s")
    else
      state = "Working"
    end
  else
    state = "Idle"
  end
  local parts = {}
  if setting("show_title", false) == true and info ~= nil and info.title ~= "" then
    table.insert(parts, info.title)
  end
  if setting("show_folder", false) == true then
    table.insert(parts, folder_name(status.cwd))
  end
  local details
  if #parts > 0 then
    details = table.concat(parts, " · ")
  elseif busy or waiting then
    details = "In a chat"
  else
    details = "Idle"
  end
  if details == "Idle" and state == "Idle" then
    state = nil
  end
  local activity = {
    details = details,
    state = state,
    start = if (busy or waiting) and t.turn then t.turn else t.opened,
    large_image = "h7",
    large_text = "h7.dev",
  }
  if setting("show_model", true) == true then
    local family = discord.family(status.model or (info and info.model))
    if family then
      activity.large_text = "h7.dev · " .. NAMES[family]
      if has(setting("model_images", {}), family) then
        activity.small_image = family
        activity.small_text = NAMES[family]
      end
    end
  end
  return activity
end

local function signature(a): string
  return table.concat({
    a.details or "",
    a.state or "",
    tostring(a.start or ""),
    a.large_text or "",
    a.small_image or "",
  }, "\n")
end

local function heard(event, ctx)
  local session = ctx.session
  if session == nil then
    return
  end
  local now = os.time()
  local key = session:key()
  if event.kind == "opened" then
    times[key] = { opened = now }
  elseif event.kind == "user" then
    times[key] = times[key] or { opened = now }
    times[key].turn = now
  end
  local activity = discord.activity(session, now)
  local sign = signature(activity)
  if sign ~= last then
    last = sign
    h7.presence.set(activity)
  end
end

for _, kind in HEARD do
  h7.on(kind, heard)
end

return discord
