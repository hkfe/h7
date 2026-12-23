-- CLI-reported costs, per chat: its totals and its last turns.
local store = h7.store
local CHAT_PREFIX = "chat/"
local MAX_CHATS = 300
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
  local ok, err = store.set(key, value)
  if ok then
    return true
  end
  -- Long threads can fill the 1 MiB store before we hit MAX_CHATS; any
  -- other failure would fail again, so nothing is dropped for it.
  if not err or err.code ~= "h7/store_quota" then
    return false
  end
  drop_oldest(keys(CHAT_PREFIX), 50)
  return (store.set(key, value))
end

-- A thread's name now: its H7 name, else its title, else its folder.
local function name_of(info): string?
  if info.name and info.name ~= "" then
    return info.name
  elseif info.title and info.title ~= "" then
    return info.title
  elseif info.cwd and info.cwd ~= "" then
    return string.match(info.cwd, "([^/\\]+)[/\\]*$") or info.cwd
  end
  return nil
end

local function identify(chat, session_id: string)
  for _, info in h7.sessions() do
    if info.session_id == session_id then
      chat.name = name_of(info) or chat.name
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
    name = event.chat_id, cost = 0, turns = 0,
    input = 0, output = 0, cache_read = 0, cache_write = 0,
    first_ms = at, recent = {},
  }
  -- A replayed turn counts once: its id is among the recent ones.
  if event.id then
    for _, turn in chat.recent do
      if turn.id == event.id then
        return
      end
    end
  end
  identify(chat, event.session_id)
  local usage = if type(event.usage) == "table" then event.usage else {}
  local input = tonumber(usage.input_tokens) or 0
  local output = tonumber(usage.output_tokens) or 0
  local cache_read = tonumber(usage.cache_read_input_tokens) or 0
  local cache_write = tonumber(usage.cache_creation_input_tokens) or 0
  local cost = event.cost_delta_usd or 0
  chat.cost += cost
  chat.turns += 1
  chat.input += input
  chat.output += output
  chat.cache_read += cache_read
  chat.cache_write += cache_write
  chat.last_ms = math.max(chat.last_ms or at, at)
  chat.last_id = event.id
  table.insert(chat.recent, {
    at_ms = at, cost = cost, ms = event.duration_ms or 0,
    model = event.model or "?", input = input, output = output,
    cache = cache_read + cache_write, id = event.id,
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
end

function M.chat(id: string)
  return get(CHAT_PREFIX .. id)
end

function M.threads(since_ms: number)
  -- A thread renamed since its last turn shows its name now.
  local names = {}
  for _, info in h7.sessions() do
    if info.chat_id then
      names[info.chat_id] = name_of(info)
    end
  end
  local threads = {}
  for _, key in keys(CHAT_PREFIX) do
    local chat = get(key)
    if chat and chat.last_ms >= since_ms then
      local id = string.sub(key, #CHAT_PREFIX + 1)
      table.insert(threads, {
        id = id,
        name = names[id] or chat.name,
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
