--!strict
-- The working line's words.
local Words = require("../src/words")

describe("the words", function()
	-- parity: P-WORKING-01
	it("are the built-in list, a new one every 4 seconds", function()
		local h = H7Test.new()
		h:Start()
		local words, opts = h:WorkingWords()
		expect(words):toEqual(Words.WORDS)
		expect(opts):toEqual({ EveryMs = 4000, Anim = "fade_in" })
	end)

	-- parity: P-WORKING-01
	it("take the words setting in place of the list, and extra words after", function()
		local h = H7Test.new()
		h:SetSetting("words", { "Thinking", "Plotting" })
		h:SetSetting("extra_words", { "Yak-shaving" })
		h:Start()
		local words = assert((h:WorkingWords()))
		expect(words):toEqual({ "Thinking", "Plotting", "Yak-shaving" })
	end)

	-- parity: P-WORKING-01
	it("keep one word a turn at 0 seconds", function()
		local h = H7Test.new()
		h:SetSetting("every_s", 0)
		h:Start()
		local _, opts = h:WorkingWords()
		expect(opts):toEqual({ Anim = "fade_in" })
	end)

	-- parity: P-WORKING-01
	it("follow a setting changed while H7 runs", function()
		local h = H7Test.new()
		h:Start()
		h:SetSetting("extra_words", { "Yak-shaving" })
		local words = assert((h:WorkingWords()))
		expect(words[#words]):toBe("Yak-shaving")
		expect(#words):toBe(#Words.WORDS + 1)
	end)
end)
