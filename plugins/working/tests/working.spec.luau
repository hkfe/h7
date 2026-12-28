--!strict
-- The working line's words.
local Words = require("../src/words")

describe("the words", function()
	it("are single words, each once", function()
		local seen = {}
		for _, word in Words.WORDS do
			expect(string.find(word, "%s")):toBeNil()
			expect(seen[word]):toBeNil()
			seen[word] = true
		end
	end)

	it("reach clients as the playful words accent", function()
		local h = H7Test.new()
		h:Start()
		local accent = h:Accent("playful")
		expect(accent.Kind):toBe("words")
		expect(accent.Words):toEqual(Words.WORDS)
	end)
end)
