--! permissions: notify
-- Notifications: an OS notification when a thread needs you, when it
-- finishes a long turn while you are not looking at it, and when it fails.
--
-- "Looking" means a window shows the thread and, when the terminal tells
-- H7 about focus, that window has it. Notes about one thread are at most
-- one every 10 seconds, and share a tag so they replace each other where
-- the system allows.
--
-- config.toml (every key is optional; these are the defaults):
--   [plugins.notifications]
--   needs_you = true          # an approval or a question waits for you
--   finished = true           # a turn ended after more than finished_after_s
--   finished_after_s = 30
--   errors = true             # a turn failed, claude stopped, an error notice
--   quiet_hours = ""          # "22:00-08:00": nothing between, local time
--   when_looking = false      # also for the thread you are looking at
--
-- H7 installs this file as <h7-home>/scripts/notifications/init.luau;
-- edit or remove it there, or add "notifications" to [plugins] disabled.

local M = {}

-- Notes about one thread, at most one per this many milliseconds.
local GAP_MS = 10000
-- A window that never reports focus counts as looking while its last key
-- is this recent.
local IDLE_MS = 120000

local last_note: { [string]: number } = {}
local last_text: { [string]: string } = {}
local last_error: { [string]: string } = {}
-- Threads whose turn is under way: claude stopping then is an error.
local busy: { [string]: boolean } = {}

local function setting(key: string, default: any): any
  local value = h7.config("plugins.notifications." .. key)
  if value == nil then
    return default
  end
  return value
end

local function on(key: string): boolean
  return setting(key, true) ~= false
end

local function now_ms(): number
  return h7.now_ms()
end

-- "22:00-08:00" as minutes after midnight, or nil.
function M.parse_quiet(spec: any): (number?, number?)
  if type(spec) ~= "string" then
    return nil, nil
  end
  local h1, m1, h2, m2 = string.match(spec, "^%s*(%d%d?):(%d%d)%s*%-%s*(%d%d?):(%d%d)%s*$")
  if not h1 then
    return nil, nil
  end
  local from = tonumber(h1) * 60 + tonumber(m1)
  local to = tonumber(h2) * 60 + tonumber(m2)
  if from >= 24 * 60 or to >= 24 * 60 or tonumber(m1) >= 60 or tonumber(m2) >= 60 then
    return nil, nil
  end
  return from, to
end

-- Whether minute `minute` of the day falls in quiet hours `spec`.
function M.quiet_at(spec: any, minute: number): boolean
  local from, to = M.parse_quiet(spec)
  if from == nil or to == nil or from == to then
    return false
  end
  if from < to then
    return minute >= from and minute < to
  end
  return minute >= from or minute < to
end

local function quiet(): boolean
  local t = os.date("*t")
  return M.quiet_at(setting("quiet_hours", ""), t.hour * 60 + t.min)
end

local function folder(path: string): string
  local name = string.match(path, "([^/\\]+)[/\\]*$")
  return name or path
end

-- The thread's name as the threads list shows it.
local function thread_name(id: string): string
  for _, s in h7.sessions() do
    if s.session_id == id then
      if s.name and s.name ~= "" then
        return s.name
      end
      if s.title ~= "" then
        return s.title
      end
      return folder(s.cwd)
    end
  end
  return id
end

-- Whether some window shows thread `id` to someone. A window that
-- reports focus counts only while focused; one that does not, while its
-- last key is recent (or always, when it reports neither).
function M.looking(id: string): boolean
  for _, c in h7.clients() do
    local client = c :: any
    if client.window and client.session == id then
      if client.focused == true then
        return true
      end
      if client.focused == nil and (client.idle_ms == nil or client.idle_ms < IDLE_MS) then
        return true
      end
    end
  end
  return false
end

local function first_line(text: string, max: number): string
  local line = string.match(text, "^%s*([^\n]*)") or ""
  if #line > max then
    line = string.sub(line, 1, max - 1) .. "…"
  end
  return line
end

local function took(ms: number): string
  local s = math.floor(ms / 1000)
  if s < 60 then
    return s .. "s"
  end
  local m = math.floor(s / 60)
  if m < 60 then
    return m .. "m " .. (s % 60) .. "s"
  end
  return math.floor(m / 60) .. "h " .. (m % 60) .. "m"
end

local function send(id: string, title: string, body: string, urgency: string)
  if quiet() then
    return
  end
  if not setting("when_looking", false) and M.looking(id) then
    return
  end
  local now = now_ms()
  if last_note[id] and now - last_note[id] < GAP_MS then
    return
  end
  local ok = h7.os.notify({ title = title, body = body, tag = "h7-" .. id, urgency = urgency })
  if ok then
    last_note[id] = now
  end
end

-- What a tool call wants, in a few words.
local function wants(tool: string, input: any): string
  if type(input) == "table" then
    local what = input.command or input.file_path or input.url or input.pattern or input.description
    if type(what) == "string" and what ~= "" then
      return tool .. ": " .. first_line(what, 160)
    end
  end
  return tool
end

h7.on("approval_needed", function(event)
  if not on("needs_you") then
    return
  end
  local id = event.session_id
  send(id, thread_name(id) .. " needs you", "Allow " .. wants(event.tool, event.input) .. "?", "critical")
end)

h7.on("question", function(event)
  if not on("needs_you") then
    return
  end
  local id = event.session_id
  local q = event.questions and event.questions[1]
  local body = if q and type(q.question) == "string" then first_line(q.question, 200) else "Claude asks you something"
  send(id, thread_name(id) .. " has a question", body, "critical")
end)

h7.on("text", function(event)
  if event.text ~= "" then
    last_text[event.session_id] = event.text
  end
end)

h7.on("user", function(event)
  busy[event.session_id] = true
  last_text[event.session_id] = nil
  last_error[event.session_id] = nil
end)

h7.on("notice", function(event)
  if event.level == "error" or event.level == "warn" then
    last_error[event.session_id] = event.text
  end
end)

h7.on("turn_ended", function(event)
  local id = event.session_id
  if event.is_error then
    if on("errors") then
      send(id, thread_name(id) .. " failed", first_line(last_error[id] or "The turn ended with an error", 200), "normal")
    end
  elseif on("finished") then
    local after = tonumber(setting("finished_after_s", 30)) or 30
    if event.duration_ms > after * 1000 then
      local body = "Done after " .. took(event.duration_ms)
      local text = last_text[id]
      if text then
        body = body .. ": " .. first_line(text, 200)
      end
      send(id, thread_name(id) .. " finished", body, "normal")
    end
  end
  busy[id] = nil
  last_text[id] = nil
  last_error[id] = nil
end)

-- Claude stopped in the middle of a turn (not a close: that is yours).
h7.on("ended", function(event)
  local id = event.session_id
  local was_busy = busy[id]
  busy[id] = nil
  if on("errors") and was_busy and event.reason ~= "closed" then
    send(id, thread_name(id) .. " stopped", first_line(event.reason, 200), "normal")
  end
end)

h7.on("closed", function(event)
  busy[event.session_id] = nil
  last_note[event.session_id] = nil
  last_text[event.session_id] = nil
  last_error[event.session_id] = nil
end)

return M
