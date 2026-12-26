--!strict
local Words = require("../src/words")

describe("words", function()
	it("takes the first sentence's first words, without the lead-in", function()
		expect(Words.visible("I need to parse argv first. Then the flags.")):toBe("parse argv first")
		expect(Words.visible("Let me look at the parser and the lexer and the tests")):toBe(
			"look at the parser and the lexer…"
		)
		expect(Words.visible("")):toBe("")
		expect(Words.visible("Fix it")):toBe("fix it")
	end)

	it("says that a sentence goes on, and does not end it on a loose word", function()
		expect(Words.visible("The reproduction shows 34 failures in 300 runs, always at one spot.")):toBe(
			"the reproduction shows 34 failures in 300 runs…"
		)
		expect(Words.visible("The staging test fails at the same rate without my change.")):toBe(
			"the staging test fails at the same rate…"
		)
		expect(Words.visible("Look at what was said and so to the end")):toBe("look at what was said…")
	end)

	it("takes a dot in a word as part of it", function()
		expect(Words.visible("Reading parse.rs next. Then more.")):toBe("reading parse.rs next")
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

describe("the plugin", function()
	local h: H7TestHarness
	local s: FakeSession
	local w: FakeWindow

	local function think(id: string, text: string)
		h:Fire("Sessions.ThinkingFinished", s, { Id = id, Text = text, DurationMs = 7000 })
	end

	beforeEach(function()
		h = H7Test.new()
		s = h:Session({ Cwd = "/repo" })
		w = h:Window({ Session = s })
		h:Start()
	end)

	-- parity: P-THINKING-01
	it("labels a thinking row with its first words", function()
		think("th1", "I need to parse argv first.\nThen the flags.")
		expect(w:Transcript()):toBe("Thinking  · parse argv first")
		expect(#h.Model.Calls):toBe(0)
	end)

	-- parity: P-THINKING-02
	it("shows only the duration with summary = off and for redacted thinking", function()
		think("th1", "")
		expect(w:Transcript()):toBe("Thinking")
		h:SetSetting("summary", "off")
		think("th2", "I need to parse argv first.")
		expect(w:Transcript()):toBe("Thinking\nThinking")
	end)

	-- parity: P-THINKING-02
	it("asks a small model with summary = model, one call at a time per thread", function()
		h:SetSetting("summary", "model")
		h:SetSetting("model", "haiku")
		local replies = { "Parsing the command line.", "Checking the tests." }
		local out, most = 0, 0
		h.Model:Reply(function(_spec: CompleteSpec): string
			out += 1
			most = math.max(most, out)
			if #h.Model.Calls == 1 then
				-- Two more blocks end while the first call is out.
				think("th2", "Let me check the flags too.")
				think("th3", "Now I should run the tests.")
			end
			out -= 1
			return table.remove(replies, 1) or "!no more replies"
		end)
		think("th1", "I need to parse argv first.")
		expect(most):toBe(1)
		expect(#h.Model.Calls):toBe(2)
		expect(h.Model.Calls[1].Model):toBe("haiku")
		expect(h.Model.Calls[1].Prompt):toContain("I need to parse argv first.")
		-- The newest block that waited is asked for when the call returns.
		expect(h.Model.Calls[2].Prompt):toContain("Now I should run the tests.")
		expect(w:Transcript()):toBe(
			"Thinking  · Parsing the command line\nThinking  · check the flags too\nThinking  · Checking the tests"
		)
	end)

	-- parity: P-THINKING-02
	it("keeps the visible words when the model has no answer", function()
		h:SetSetting("summary", "model")
		h.Model:Reply(function(_spec: CompleteSpec): string
			return "!unavailable"
		end)
		think("th1", "I need to parse argv first.")
		expect(w:Transcript()):toBe("Thinking  · parse argv first")
		think("th2", "Let me check the flags too.")
		expect(#h.Model.Calls):toBe(2)
	end)

	it("labels the rows of a reopened chat", function()
		think("th1", "I need to parse argv first.")
		h:Restart()
		expect(w:Transcript()):toBe("Thinking  · parse argv first")
	end)
end)
