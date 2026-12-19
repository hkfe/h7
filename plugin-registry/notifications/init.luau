--! permissions: notify
-- Notifications: an OS notification when a thread needs you, when it
-- finishes a long turn while you are not looking at it, and when it fails.
--
-- An approval or a question is announced when it still waits after
-- needs_you_after_s (whoever watches answers sooner). A finished or failed
-- turn is announced when no window shows the thread to someone ("looking":
-- a window is on it and its terminal does not say it lost the focus).
-- Notes about one thread are at most one every 10 seconds, except that an
-- approval or a question always gets through.
--
-- By default a note names the thread only by the name you gave it, else
-- its folder, and says what happened ("needs you: Bash"), never what was
-- typed or written: what Claude runs, asks or answers stays in H7 unless
-- previews = true.
--
-- config.toml (every key is optional; these are the defaults):
--   [plugins.notifications]
--   needs_you = true          # an approval or a question waits for you
--   needs_you_after_s = 15    # ... and still waits after this long
--   finished = true           # a turn ended after more than finished_after_s
--   finished_after_s = 30
--   errors = true             # a turn failed, or claude stopped mid-turn
--   quiet_hours = ""          # "22:00-08:00": nothing between, local time
--   when_looking = false      # also for the thread you are looking at
--   previews = false          # show the chat's title, the command, the
--                             # question and the reply's first line
--
-- H7 installs this file as <h7-home>/scripts/notifications/init.luau;
-- edit or remove it there, or add "notifications" to [plugins] disabled.

local M = {}

-- Notes about one thread, at most one per this many milliseconds.
local GAP_MS = 10000
-- A window that reports focus but no key for this long is not looked at.
local IDLE_MS = 120000

local last_note: { [string]: number } = {}
local last_text: { [string]: string } = {}
local last_error: { [string]: string } = {}
-- Threads whose turn is under way (when it started): claude stopping then
-- is an error, and the start times a turn that reports no duration.
local busy: { [string]: number } = {}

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

local function previews(): boolean
  return setting("previews", false) == true
end

-- At most `max` characters of `text`, never a broken one.
function M.cut(text: string, max: number): string
  local n = utf8.len(text)
  if n == nil then
    -- Not UTF-8: keep the ASCII start only.
    text = string.match(text, "^[\1-\127]*") or ""
    n = #text
  end
  if n <= max then
    return text
  end
  local stop = utf8.offset(text, max) or (#text + 1)
  return string.sub(text, 1, stop - 1) .. "…"
end

local function first_line(text: string, max: number): string
  return M.cut(string.match(text, "^%s*([^\r\n]*)") or "", max)
end

-- The thread's name: the one you gave it, else (with previews) its
-- title, else its folder.
local function thread_name(id: string): string
  for _, s in h7.sessions() do
    if s.session_id == id then
      if s.name and s.name ~= "" then
        return first_line(s.name, 60)
      end
      if previews() and s.title ~= "" then
        return first_line(s.title, 60)
      end
      if s.cwd ~= "" then
        return first_line(folder(s.cwd), 60)
      end
      return "A thread"
    end
  end
  return "A thread"
end

-- Whether a window shows thread `id` to someone: it is on the thread,
-- its terminal does not say it lost the focus, and (when it reports keys)
-- one came lately. `focused` and `idle_ms` come from terminals that report
-- them; without them a window on the thread counts as looked at.
function M.looking(id: string): boolean
  for _, c in h7.clients() do
    local client = c :: any
    if client.window and client.session == id and client.focused ~= false then
      if client.idle_ms == nil or client.idle_ms < IDLE_MS then
        return true
      end
    end
  end
  return false
end

-- Whether thread `id` still waits on an approval or an answer.
local function waiting(id: string): boolean
  for _, s in h7.sessions() do
    if s.session_id == id then
      return s.waiting == true
    end
  end
  return false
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
  -- Whoever looks answers an approval in time: only finished and failed
  -- turns check for a window.
  if urgency ~= "critical" and not setting("when_looking", false) and M.looking(id) then
    return
  end
  local now = now_ms()
  -- An approval or a question always gets through; others wait their gap.
  if urgency ~= "critical" and last_note[id] and now - last_note[id] < GAP_MS then
    return
  end
  local sent, ok = pcall(h7.os.notify, {
    title = M.cut(title, 100),
    body = M.cut(body, 300),
    tag = "h7-" .. id,
    urgency = urgency,
  })
  if sent and ok then
    last_note[id] = now
  end
end

-- What a tool call wants: the tool, and with previews what it runs.
local function wants(tool: string, input: any): string
  tool = first_line(tostring(tool or "a tool"), 40)
  if previews() and type(input) == "table" then
    local what = input.command or input.file_path or input.url or input.pattern or input.description
    if type(what) == "string" and what ~= "" then
      return tool .. ": " .. first_line(what, 160)
    end
  end
  return tool
end

local function started(id: string)
  if not busy[id] then
    busy[id] = now_ms()
  end
end

-- Sends a needs-you note now, or after needs_you_after_s if the thread
-- still waits then.
local function needs_you(id: string, title: string, body: string)
  local after = tonumber(setting("needs_you_after_s", 15)) or 15
  if after <= 0 then
    send(id, title, body, "critical")
    return
  end
  h7.after(after * 1000, function()
    if waiting(id) then
      send(id, title, body, "critical")
    end
  end)
end

h7.on("approval_needed", function(event)
  if not on("needs_you") then
    return
  end
  local id = event.session_id
  needs_you(id, thread_name(id) .. " needs you", "Allow " .. wants(event.tool, event.input) .. "?")
end)

h7.on("question", function(event)
  if not on("needs_you") then
    return
  end
  local id = event.session_id
  local q = event.questions and event.questions[1]
  local body = if previews() and q and type(q.question) == "string"
    then first_line(q.question, 200)
    else "Claude asks you something"
  needs_you(id, thread_name(id) .. " has a question", body)
end)

h7.on("text", function(event)
  started(event.session_id)
  if event.text ~= "" then
    last_text[event.session_id] = event.text
  end
end)

-- Claude may start a turn of its own (after background work): any of
-- these means one is under way.
for _, kind in { "thinking", "tool_call" } do
  h7.on(kind, function(event)
    started(event.session_id)
  end)
end

h7.on("user", function(event)
  busy[event.session_id] = now_ms()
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
      local why = if previews() and last_error[id] then first_line(last_error[id], 200)
        else "The turn ended with an error"
      send(id, thread_name(id) .. " failed", why, "normal")
    end
  elseif on("finished") then
    local after = tonumber(setting("finished_after_s", 30)) or 30
    -- Some backends report no duration: then the time since it started.
    local took_ms = tonumber(event.duration_ms) or 0
    if took_ms <= 0 and busy[id] then
      took_ms = now_ms() - busy[id]
    end
    if took_ms > after * 1000 then
      local body = "Done after " .. took(took_ms)
      local text = last_text[id]
      if previews() and text then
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
    local why = if previews() then first_line(tostring(event.reason), 200) else "Claude stopped mid-turn"
    send(id, thread_name(id) .. " stopped", why, "normal")
  end
end)

h7.on("closed", function(event)
  busy[event.session_id] = nil
  last_note[event.session_id] = nil
  last_text[event.session_id] = nil
  last_error[event.session_id] = nil
end)

return M
