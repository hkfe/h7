-- CLI-reported costs. A chat's totals outlive its recent turns, and a
-- UTC day's total outlives the chats that contributed to it.
local store = h7.store
local CHAT_PREFIX = "chat/"
local MAX_CHATS = 300
local MAX_DAYS = 400
local RECENT = 50

local M = {}

-- An unreadable store must not stop /usage from showing history.
local function get(key: string)
  local ok, value = pcall(store.get, key)
  return if ok then value else nil
end

local function keys(prefix: string)
  local ok, list = pcall(store.keys, prefix)
  return if ok then list else {}
end

local function drop_oldest(chats, count: number)
  -- Read each chat just once, including when the store is full.
  local times = {}
  for _, key in chats do
    local chat = get(key)
    times[key] = if chat then chat.last_ms else 0
  end
  table.sort(chats, function(a, b)
    if times[a] ~= times[b] then
      return times[a] < times[b]
    end
    return a < b
  end)
  for i = 1, math.min(count, #chats) do
    pcall(store.delete, chats[i])
  end
end

local function save(key: string, value): boolean
  if store.set(key, value) then
    return true
  end
  -- Long threads can fill the 1 MiB store before we hit MAX_CHATS.
  drop_oldest(keys(CHAT_PREFIX), 50)
  return (store.set(key, value))
end

local function identify(chat, session_id: string)
  for _, info in h7.sessions() do
    if info.session_id == session_id then
      chat.cwd = info.cwd
      if info.name and info.name ~= "" then
        chat.name = info.name
      elseif info.title and info.title ~= "" then
        chat.name = info.title
      elseif info.cwd ~= "" then
        chat.name = string.match(info.cwd, "([^/\\]+)[/\\]*$") or info.cwd
      end
      return
    end
  end
end

function M.record(event)
  if not event.chat_id or event.chat_id == "" then
    return
  end
  local key = CHAT_PREFIX .. event.chat_id
  local at = event.at_ms or h7.now_ms()
  local chat = get(key) or {
    name = event.chat_id, cwd = "", cost = 0, turns = 0,
    input = 0, output = 0, cache_read = 0, cache_write = 0,
    first_ms = at, recent = {},
  }
  if event.id and event.id == chat.last_id then
    return
  end
  identify(chat, event.session_id)
  local usage = if type(event.usage) == "table" then event.usage else {}
  local input = tonumber(usage.input_tokens) or 0
  local output = tonumber(usage.output_tokens) or 0
  local cost = event.cost_delta_usd or 0
  chat.cost += cost
  chat.turns += 1
  chat.input += input
  chat.output += output
  chat.cache_read += tonumber(usage.cache_read_input_tokens) or 0
  chat.cache_write += tonumber(usage.cache_creation_input_tokens) or 0
  chat.last_ms = at
  chat.last_id = event.id
  table.insert(chat.recent, {
    at_ms = at, cost = cost, ms = event.duration_ms or 0,
    model = event.model or "?", input = input, output = output,
  })
  if #chat.recent > RECENT then
    table.remove(chat.recent, 1)
  end
  if not save(key, chat) then
    return
  end
  if chat.turns == 1 then
    local chats = keys(CHAT_PREFIX)
    if #chats > MAX_CHATS then
      drop_oldest(chats, #chats - MAX_CHATS)
    end
  end

  local day = os.date("!%Y-%m-%d", math.floor(at / 1000)) :: string
  local day_key = "day/" .. day
  local previous = get(day_key)
  if save(day_key, (previous or 0) + cost) and previous == nil then
    -- Store keys are sorted, so the oldest UTC dates come first.
    local days = keys("day/")
    for i = 1, #days - MAX_DAYS do
      pcall(store.delete, days[i])
    end
  end
end

function M.day_cost(day: string): number?
  return get("day/" .. day)
end

function M.chat(id: string)
  return get(CHAT_PREFIX .. id)
end

function M.threads(since_ms: number)
  local threads = {}
  for _, key in keys(CHAT_PREFIX) do
    local chat = get(key)
    if chat and chat.last_ms >= since_ms then
      table.insert(threads, {
        id = string.sub(key, #CHAT_PREFIX + 1),
        name = chat.name,
        cost = chat.cost,
        turns = chat.turns,
        tokens = chat.input + chat.output + chat.cache_read + chat.cache_write,
      })
    end
  end
  table.sort(threads, function(a, b)
    if a.cost ~= b.cost then
      return a.cost > b.cost
    end
    return a.id < b.id
  end)
  return threads
end

return M
