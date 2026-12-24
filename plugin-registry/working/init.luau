-- The working line's words while Claude thinks: "⠹ Pondering…  (0:12 ·
-- esc to interrupt)" in place of "Thinking…". A word at random each
-- turn, another every few seconds, each fading in (the motion plugin's
-- `fade_in`). What Claude is doing with a tool ("Reading main.rs",
-- "Running cargo") and the finished line stay as they are.
--
-- In config.toml (or `/plugin settings working`):
--   [plugins.working]
--   words = ["Thinking", "Plotting"]   -- these instead of the list below
--   extra_words = ["Yak-shaving"]      -- these as well as the list
--   every_s = 4                        -- a new word every 4s; 0: one a turn

local motion = h7.require("motion")

local WORDS = {
  "Pondering", "Mulling", "Noodling", "Brewing", "Tinkering", "Puzzling",
  "Scheming", "Musing", "Percolating", "Cogitating", "Ruminating", "Simmering",
  "Conjuring", "Untangling", "Forging", "Hammering", "Kindling", "Smelting",
  "Whittling", "Sketching", "Divining", "Hatching", "Stewing", "Marinating",
  "Yak-shaving", "Ideating", "Developing", "Creating", "Establishing",
}

-- A config value as a list of words: a list, or one word.
local function list(value: any): { string }
  if type(value) == "string" then
    return { value }
  end
  local out = {}
  if type(value) == "table" then
    for _, word in value do
      if type(word) == "string" then
        table.insert(out, word)
      end
    end
  end
  return out
end

local words = table.clone(WORDS)
if h7.settings.words ~= nil then
  words = list(h7.settings.words)
end
for _, word in list(h7.settings.extra_words) do
  table.insert(words, word)
end

local every = h7.settings.every_s
if type(every) ~= "number" then
  every = 4
end

h7.working_words(words, {
  every_ms = if every > 0 then math.floor(every * 1000) else nil,
  style = motion.style("fade_in"),
})
