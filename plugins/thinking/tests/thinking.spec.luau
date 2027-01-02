--!strict
local Words = require("../src/words")

describe("words", function()
	it("takes the first sentence's first words, without the lead-in", function()
		expect(Words.visible("I need to parse argv first. Then the flags.")):toBe("parse argv first")
		expect(Words.visible("Let me look at the parser and the lexer and the tests")):toBe(
			"look at the parser and the"
		)
		expect(Words.visible("")):toBe("")
	end)

	it("cleans a model's answer", function()
		expect(Words.fromModel("\"Parsing argv.\"\nmore")):toBe("Parsing argv")
		expect(Words.fromModel("one two three four five six seven")):toBe("one two three four five six")
	end)

	it("never cuts a character in half in the prompt", function()
		local prompt = Words.prompt(string.rep("é", 3000))
		expect(utf8.len(prompt) ~= nil):toBe(true)
	end)
end)
