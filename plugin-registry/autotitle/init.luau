--! permissions: model
-- Names each chat from what it is about, in 3 to 6 words, by asking a
-- small model (Haiku): after the first exchange, then every few turns
-- in case the topic changed. A name the user gave (/rename) is kept: the
-- plugin stops naming that chat.
--
-- config.toml:
--   [autotitle]
--   model = "haiku"   -- the model to ask
--   every = 6         -- turns between checks that the topic still fits
--
-- Each call runs the user's own claude headless, with no tools, at most
-- $0.05 and 60 s (see h7.complete). Turn it off with
-- `plugins.disabled = ["autotitle"]`.
--
-- H7 installs this file as <h7-home>/scripts/autotitle/init.luau.

local MAX_TEXT = 1500
local MAX_LINES = 40

-- What the plugin knows of each session, by `session:key()`: the chat's
-- lines ("User: ...", "Assistant: ..."), the turns they hold, the name it
-- gave, the turn it last checked, whether a call is out, and whether the
-- user named the chat (then it stops).
type State = {
  lines: { { turn: number, text: string } },
  turns: number,
  named: string?,
  at: number,
  asking: boolean,
  off: boolean,
}
local sessions: { [number]: State } = {}

-- Whether byte `at` of `text` is inside a UTF-8 character, not its start.
local function inside(text: string, at: number): boolean
  local byte = string.byte(text, at)
  return byte ~= nil and byte >= 0x80 and byte < 0xC0
end

-- At most `most` bytes from the start, never half a character.
local function head(text: string, most: number): string
  local stop = most
  while stop > 0 and inside(text, stop + 1) do
    stop -= 1
  end
  return string.sub(text, 1, stop)
end

-- At most `most` bytes from the end, never half a character.
local function tail(text: string, most: number): string
  local start = math.max(1, #text - most + 1)
  while inside(text, start) do
    start += 1
  end
  return string.sub(text, start)
end

local function cut(text: string, most: number): string
  if #text <= most then
    return text
  end
  return head(text, most) .. " ..."
end

local function add(state: State, who: string, text: string)
  if who == "User" then
    state.turns += 1
  elseif state.turns == 0 then
    return
  end
  table.insert(state.lines, { turn = state.turns, text = who .. ": " .. cut(text, MAX_TEXT) })
  -- The first exchange stays; older lines after it go.
  while #state.lines > MAX_LINES do
    table.remove(state.lines, 3)
  end
end

-- The session's state; a reopened chat starts from its stored transcript.
local function state_of(session): State
  local key = session:key()
  local state = sessions[key]
  if state then
    return state
  end
  state = { lines = {}, turns = 0, named = nil, at = 0, asking = false, off = false }
  for _, event in session:history() do
    if event.type == "user_message" then
      add(state, "User", event.text)
    elseif event.type == "text" then
      add(state, "Assistant", event.text)
    end
  end
  sessions[key] = state
  return state
end

-- The lines from turn `from` on, the latest kept when they are long.
-- From the start, the first exchange (the user's request) always stays,
-- and the latest fill the rest.
local function since(state: State, from: number): string
  local out = {}
  for _, line in state.lines do
    if line.turn >= from then
      table.insert(out, line.text)
    end
  end
  local text = table.concat(out, "\n\n")
  if #text <= 4 * MAX_TEXT then
    return text
  end
  if from == 1 and #out > 2 then
    local first = out[1] .. "\n\n" .. out[2]
    local rest = table.concat(out, "\n\n", 3)
    return first .. "\n\n...\n\n" .. tail(rest, 4 * MAX_TEXT - #first)
  end
  return "... " .. tail(text, 4 * MAX_TEXT)
end

-- The model's answer as a title: one line, no quotes or end punctuation,
-- at most 6 words. Nil when nothing is left.
local function clean(text: string?): string?
  if not text then
    return nil
  end
  local line = string.match(text, "^%s*([^\n]*)") or ""
  line = string.gsub(line, "^[Tt]itle:%s*", "")
  line = string.gsub(line, "^[\"'`*]+", "")
  line = string.gsub(line, "[\"'`*%.!?:;,%s]+$", "")
  local words = {}
  for word in string.gmatch(line, "%S+") do
    table.insert(words, word)
    if #words == 6 then
      break
    end
  end
  if #words == 0 then
    return nil
  end
  return table.concat(words, " ")
end

-- The thread's H7 name, if it has one. The thread knows it while a change
-- of agent moves it to another chat. Once the thread is closed only the chat
-- does: not to find it there would put the plugin's title over the user's.
local function name_of(session, chat: string): string?
  local info = session:info()
  if info and info.name then
    return info.name
  end
  local kept = h7.chat(chat)
  return if kept then kept.name else nil
end

h7.on("user", function(event, ctx)
  if ctx.session then
    add(state_of(ctx.session), "User", event.text)
  end
end)

h7.on("text", function(event, ctx)
  if ctx.session then
    add(state_of(ctx.session), "Assistant", event.text)
  end
end)

h7.on("turn_ended", function(_, ctx)
  local session = ctx.session
  if not session then
    return
  end
  local chat = session:status().session_id
  local state = state_of(session)
  if not chat or state.asking or state.off or state.turns == 0 then
    return
  end
  local name = name_of(session, chat)
  if name ~= state.named then
    -- Named by the user, now or before this plugin saw the chat.
    state.off = true
    return
  end
  local every = math.max(1, tonumber(h7.config("autotitle.every")) or 6)
  if state.named and state.turns - state.at < every then
    return
  end
  local prompt
  if state.named then
    prompt = "A chat between a user and a coding assistant is titled \""
      .. state.named
      .. "\". Here is what was said since.\n\n"
      .. since(state, state.at + 1)
      .. "\n\nIf the topic changed, reply with a new title of 3 to 6 words."
      .. " If it did not, reply with the same title. Reply with the title only."
  else
    prompt = "Write a title of 3 to 6 words for this chat between a user and a coding assistant."
      .. " Reply with the title only: no quotes, no punctuation at the end.\n\n"
      .. since(state, 1)
  end
  state.asking = true
  local turns = state.turns
  local model = h7.config("autotitle.model") or "haiku"
  local ok, err = pcall(h7.complete, { model = model, prompt = prompt, max_tokens = 24 }, function(answer, _)
    state.asking = false
    local title = clean(answer.text)
    if not title then
      return
    end
    state.at = turns
    -- The thread may be on another chat by now: its agent was changed.
    local chat = session:status().session_id or chat
    -- The user may have renamed it while the model thought.
    if name_of(session, chat) ~= state.named then
      state.off = true
      return
    end
    if title ~= state.named then
      state.named = h7.rename_chat(chat, title)
    end
  end)
  if not ok then
    -- No call went out, so no answer will reset `asking`: ask again next turn.
    state.asking = false
    error(err, 0)
  end
end)

return { clean = clean }
