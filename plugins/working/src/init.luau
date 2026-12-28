--!strict
-- The working line's words while an agent thinks ("Pondering" in place of
-- "Thinking"), offered as a words accent (spec 9.6). The person picks it
-- in their client, which shows a word at random each turn and another
-- every few seconds.

local UI = h7:GetService("UI")
local Words = require("./words")

UI:Words("playful", { Label = "Playful", Words = Words.WORDS })
