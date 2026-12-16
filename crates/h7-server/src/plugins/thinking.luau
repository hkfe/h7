-- A few words about each finished thinking block, for its line in the
-- chat: "thought for 7s about parsing argv".
--
-- `thinking.summary` in config.toml:
--   "visible" (default): the first words of the visible thinking text;
--   "model": a summary written by a model. TODO: H7 has no cheap
--            server-side model call yet, so this does what "visible" does;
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

h7.on("thinking", function(event, ctx)
  local mode = h7.config("thinking.summary") or "visible"
  if mode == "off" or not event.text or event.text == "" then
    return
  end
  -- "model" falls back to "visible" until there is a model to ask.
  local summary = words(event.text)
  if summary ~= "" then
    ctx.label(event.id, summary, motion.style("fade_in"))
  end
end)
