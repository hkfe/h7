--! permissions: model
-- A few words about each finished thinking block, for its line in the
-- chat: "thought for 7s about parsing argv".
--
-- `thinking.summary` in config.toml:
--   "visible" (default): the first words of the visible thinking text;
--   "model": a few words written by a small model (`thinking.model`,
--            default "haiku") through h7.complete, one at a time per
--            chat; the visible words if it has no answer, or while
--            one is still being written;
--   "off":   no words, only the duration.
-- Redacted thinking has no text: its line shows only the duration.
-- A label fades in (the motion plugin's `fade_in`).

local motion = h7.require("motion")

local LEADS = {
  "the user wants me to ", "the user wants ", "the user is asking me to ", "the user is asking ",
  "the user asks ", "i need to ", "i should ", "i'll ", "i will ", "let me ", "now i ", "now ",
  "okay, ", "ok, ", "ok so ", "so ", "first, ", "first ",
}

local function words(text: string): string
  local first = string.match(text, "^%s*(.-)[%.!?\n]") or text
  first = string.gsub(first, "%s+", " ")
  local lower = string.lower(first)
  for _, lead in LEADS do
    if string.sub(lower, 1, #lead) == lead then
      first = string.sub(first, #lead + 1)
      lower = string.lower(first)
    end
  end
  local out = {}
  for word in string.gmatch(first, "%S+") do
    table.insert(out, word)
    if #out == 6 then
      break
    end
  end
  local summary = table.concat(out, " ")
  summary = string.gsub(summary, "[%p]+$", "")
  return string.lower(string.sub(summary, 1, 1)) .. string.sub(summary, 2)
end

-- A model's answer: its first line, no quotes or end punctuation, at
-- most 6 words.
local function model_words(text: string): string
  local line = string.match(text, "^%s*([^\n]*)") or ""
  line = string.gsub(line, "^[\"'`*]+", "")
  line = string.gsub(line, "[\"'`*%.!?:;,%s]+$", "")
  local out = {}
  for word in string.gmatch(line, "%S+") do
    table.insert(out, word)
    if #out == 6 then
      break
    end
  end
  return table.concat(out, " ")
end

-- At most `most` bytes from the start, never half a UTF-8 character.
local function head(text: string, most: number): string
  local stop = most
  while stop > 0 do
    local byte = string.byte(text, stop + 1)
    if byte == nil or byte < 0x80 or byte >= 0xC0 then
      break
    end
    stop -= 1
  end
  return string.sub(text, 1, stop)
end

-- When each chat's model call went out: one at a time, so a turn full
-- of thinking blocks does not start a `claude` per block. One with no
-- answer after 90 s (a permission question nobody answered) is let go.
local asking: { [string]: number } = {}

h7.on("thinking", function(event, ctx)
  local mode = h7.config("thinking.summary") or "visible"
  if mode == "off" or not event.text or event.text == "" then
    return
  end
  local chat = if ctx.session then ctx.session:key() else ""
  if mode == "model" and os.time() - (asking[chat] or 0) > 90 then
    asking[chat] = os.time()
    local prompt = "In 2 to 6 lowercase words, say what this reasoning is about."
      .. " Reply with the words only, no punctuation.\n\n"
      .. head(event.text, 4000)
    local model = h7.config("thinking.model") or "haiku"
    h7.complete({ model = model, prompt = prompt, max_tokens = 20 }, function(answer, ctx)
      asking[chat] = nil
      local summary = answer.text and model_words(answer.text) or ""
      if summary == "" then
        summary = words(event.text)
      end
      if summary ~= "" then
        ctx.label(event.id, summary, motion.style("fade_in"))
      end
    end)
    return
  end
  local summary = words(event.text)
  if summary ~= "" then
    ctx.label(event.id, summary, motion.style("fade_in"))
  end
end)
