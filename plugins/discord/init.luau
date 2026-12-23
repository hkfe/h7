-- discord: what you do in H7, on your Discord profile (Rich Presence).
--
-- One card for the whole machine, from every thread H7 holds: the one
-- waiting for you, else a working one, else the one a window shows.
--
--   Coding with Claude            (or "Working on <title · folder>")
--   Running Bash · 2 agents       ("Waiting for you", "Working", "Idle")
--   00:42 elapsed                 (since that state began)
--
-- "2 agents" are the other threads at work. The card goes away when no
-- window is open and nothing works. H7 connects to whichever Discord
-- runs, sends at most one update every 4 s (the latest), retries quietly
-- every 30 s when Discord is not running, and clears it when H7 exits.
-- `/plugin info discord` says how the connection is.
--
-- Privacy, under [plugins.discord] in config.toml (`/plugin settings
-- discord` edits them; the old [discord] still counts for a key the new
-- table does not set):
--
--   show_title = false     -- the chat's name, given by you or by autotitle
--                          -- (names can be private); never its first
--                          -- message, which is what an unnamed chat's
--                          -- title is
--   show_folder = false    -- the chat's folder name
--   show_action = false    -- the program or file's name ("Running cargo",
--                          -- "Edit lib.rs") instead of only the tool
--                          -- ("Running Bash"); never arguments, URLs,
--                          -- searches or folders
--   show_model = true      -- Opus, Sonnet or Haiku, in the logo's tooltip
--   model_images = []      -- model keys your Discord app has as art
--                          -- assets ("opus", "sonnet", "haiku"): shown
--                          -- as the small image
--   client_id = "..."      -- your own Discord app instead of h7.dev's

local MODELS = { "opus", "sonnet", "haiku" }
local NAMES = { opus = "Opus", sonnet = "Sonnet", haiku = "Haiku" }
-- The events that can change what shows. Every folder's copy of the
-- plugin draws the same card from `h7.sessions()`, whichever thread the
-- event is about.
local HEARD = {
  "opened",
  "attached",
  "detached",
  "closed",
  "dormant",
  "woke",
  "user",
  "status",
  "tool_call",
  "approval_needed",
  "approval_resolved",
  "approval_cancelled",
  "question",
  "turn_ended",
  "ended",
  -- A privacy setting turned off hides what it showed at once.
  "settings_changed",
}

local discord = {}

-- A setting's value: plugin.toml declares each one with its default, and
-- H7 reads [plugins.discord] (then the old [discord]).
local function setting(key: string)
  return h7.settings[key]
end

-- The spaces that go from around a setting besides ASCII ones (%s):
-- Unicode's, as plugin.toml's pattern lets through.
local SPACES = {
  "\u{85}", "\u{A0}", "\u{1680}", "\u{2028}", "\u{2029}", "\u{202F}", "\u{205F}", "\u{3000}", "\u{FEFF}",
}
for code = 0x2000, 0x200A do
  table.insert(SPACES, utf8.char(code))
end

-- `text` without spaces around it, Unicode ones too.
local function trim(text: string): string
  local before: string
  repeat
    before = text
    text = string.match(text, "^%s*(.-)%s*$") or text
    for _, space in SPACES do
      if string.sub(text, 1, #space) == space then
        text = string.sub(text, #space + 1)
      end
      if #text >= #space and string.sub(text, -#space) == space then
        text = string.sub(text, 1, -#space - 1)
      end
    end
  until text == before
  return text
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

-- 3 waiting for you, 2 working, 1 shown in a window, 0 nothing to show.
local function rank(info): number
  if info.waiting == true then
    return 3
  elseif info.busy == true then
    return 2
  elseif (info.attached_clients or 0) > 0 then
    return 1
  end
  return 0
end

local function better(a, b): boolean
  local ra, rb = rank(a), rank(b)
  if ra ~= rb then
    return ra > rb
  end
  local wa, wb = (a.attached_clients or 0) > 0, (b.attached_clients or 0) > 0
  if wa ~= wb then
    return wa
  end
  local sa, sb = a.since_ms or 0, b.since_ms or 0
  if sa ~= sb then
    return sa > sb
  end
  return a.session_id < b.session_id
end

-- The thread the card is about, from `h7.sessions()`: nil if no window is
-- open and nothing works.
function discord.focus(list)
  local best = nil
  for _, info in list do
    if rank(info) > 0 and (best == nil or better(info, best)) then
      best = info
    end
  end
  return best
end

-- The file tools whose file show_action names (by its name alone).
local FILE_TOOLS = { Read = true, Write = true, Edit = true }

-- A command's verb: `Run` (H7 0.5.0 on) or `Bash` (older). Both show as
-- "Running Bash".
local COMMANDS = { Run = true, Bash = true }

-- The last part of a path.
local function base_name(path: string): string
  return string.match(path, "([^/\\]+)[/\\]?$") or path
end

-- "Running Bash", or with show_action "Running cargo" (the program only:
-- the rest of a command can hold secrets) or "Edit lib.rs". Never a URL,
-- a search, or a folder: the card is public.
local function doing(action: string?): string
  if action == nil or action == "" then
    return "Working"
  end
  local verb, rest = string.match(action, "^(%S+)%s*(.*)$")
  if verb == nil then
    return "Working"
  end
  if COMMANDS[verb] then
    verb = "Bash"
  end
  if setting("show_action") ~= true or rest == "" then
    return "Running " .. verb
  end
  if verb == "Bash" then
    for word in string.gmatch(rest, "%S+") do
      -- `TOKEN=... cmd`: the assignment is not the program.
      if not string.find(word, "=", 1, true) then
        local program = string.gsub(base_name(word), "[\"'`]", "")
        if program ~= "" then
          return "Running " .. program
        end
        break
      end
    end
    return "Running " .. verb
  end
  if FILE_TOOLS[verb] then
    return verb .. " " .. base_name(rest)
  end
  return "Running " .. verb
end

-- What to show for the sessions `list` (as `h7.sessions()` gives them), by
-- the privacy settings; nil for nothing.
function discord.activity(list)
  local focus = discord.focus(list)
  if focus == nil then
    return nil
  end
  local state
  if focus.waiting == true then
    state = "Waiting for you"
  elseif focus.busy == true then
    state = doing(focus.action)
  else
    state = "Idle"
  end
  local others = 0
  for _, info in list do
    if info.session_id ~= focus.session_id and (info.busy == true or info.waiting == true) then
      others += 1
    end
  end
  if others > 0 then
    state = state .. string.format(" · %d agent%s", others, if others == 1 then "" else "s")
  end
  local parts = {}
  -- The name only: `title` falls back to the chat's first message.
  if setting("show_title") == true and focus.name ~= nil and focus.name ~= "" then
    table.insert(parts, focus.name)
  end
  if setting("show_folder") == true then
    table.insert(parts, folder_name(focus.cwd))
  end
  local details = "Coding with Claude"
  if #parts > 0 then
    details = "Working on " .. table.concat(parts, " · ")
  end
  local activity = {
    details = details,
    state = state,
    large_image = "h7",
    large_text = "h7.dev",
  }
  if focus.since_ms ~= nil then
    activity.start = math.floor(focus.since_ms / 1000)
  end
  -- Your own Discord app, if you set one; else H7's. H7 gives a number
  -- in config.toml (client_id = 1234) as text; spaces around it go.
  local app_id = setting("client_id")
  if type(app_id) == "string" then
    activity.app_id = string.match(trim(app_id), "^(%d+)$")
  end
  if setting("show_model") == true then
    local family = discord.family(focus.model)
    if family then
      activity.large_text = "h7.dev · " .. NAMES[family]
      if has(setting("model_images"), family) then
        activity.small_image = family
        activity.small_text = NAMES[family]
      end
    end
  end
  return activity
end

local function heard(event, _ctx)
  local list = h7.sessions()
  if event.kind == "opened" then
    -- A window attaches next and draws the card then; a thread opening
    -- alone changes nothing, unless something works or a window already
    -- shows it. H7 sends `opened` again after the plugin reloads (an
    -- update, say): the card is drawn anew then, with the new settings.
    local drawn = false
    for _, info in list do
      drawn = drawn or rank(info) > 0
    end
    if not drawn then
      return
    end
  end
  -- The same card again is not sent: the server keeps only changes.
  local activity = discord.activity(list)
  if activity == nil then
    h7.presence.clear()
  else
    h7.presence.set(activity)
  end
end

for _, kind in HEARD do
  h7.on(kind, heard)
end

return discord
