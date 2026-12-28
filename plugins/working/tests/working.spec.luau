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

	it("take the words setting in place of the list, and extra words after", function()
		expect(Words.list({ "Thinking", "Plotting" }, { "Yak-shaving" })):toEqual({ "Thinking", "Plotting", "Yak-shaving" })
		local all = Words.list(nil, { "Yak-shaving" })
		expect(#all):toBe(#Words.WORDS + 1)
		expect(all[#all]):toBe("Yak-shaving")
	end)
end)
