--!strict
-- The working line's words while an agent thinks ("Pondering" in place of
-- "Thinking"), offered as a words accent (spec 9.6). The person picks it
-- in their client, which shows a word at random each turn and another
-- every few seconds.
--
-- Settings (/plugin settings working, or <home>/plugins/working/settings.toml):
--   words = ["Thinking", "Plotting"]   -- these instead of the built-in list
--   extra_words = ["Yak-shaving"]      -- these as well as the list

local UI = h7:GetService("UI")
local Settings = h7:GetService("Settings")
local Words = require("./words")

local words = Settings:MaybeList("words")
local extra = Settings:List("extra_words")

-- The words as the settings say now, offered again when one changes.
local function offer()
	UI:Words("playful", { Label = "Playful", Words = Words.list(words:Get(), extra:Get()) })
end

offer()
h7.Root:Observer(words):OnChange(offer)
h7.Root:Observer(extra):OnChange(offer)
