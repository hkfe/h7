--!strict
-- The working line's words while Claude thinks: "⠹ Pondering…  (0:12 ·
-- esc to interrupt)" in place of "Thinking…". A word at random each
-- turn, another every few seconds, each fading in (the `fade_in` preset).
-- What Claude is doing with a tool ("Reading main.rs", "Running cargo")
-- and the finished line stay as they are.
--
-- In config.toml (or `/plugin settings working`):
--   [plugins.working]
--   words = ["Thinking", "Plotting"]   -- these instead of the list below
--   extra_words = ["Yak-shaving"]      -- these as well as the list
--   every_s = 4                        -- a new word every 4s; 0: one a turn

local UI = h7:GetService("UI")
local Settings = h7:GetService("Settings")
local Words = require("./words")

local words = Settings:MaybeList("words")
local extra = Settings:List("extra_words")
local every = Settings:Number("every_s")

-- The words as the settings say now, sent again when one changes.
local function send()
	local opts = Words.options(words:Get(), extra:Get(), every:Get())
	UI:SetWorkingWords(opts.Words, { EveryMs = opts.EveryMs, Anim = "fade_in" })
end

send()
h7.Root:Observer(words):OnChange(send)
h7.Root:Observer(extra):OnChange(send)
h7.Root:Observer(every):OnChange(send)
