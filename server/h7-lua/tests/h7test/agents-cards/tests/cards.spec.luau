--!strict
local Card = require("../src/card")

describe("formatting", function()
	it("counts tools and tokens", function()
		expect(Card.counts(14, 8200)):toBe("14 tools · 8.2k tokens")
		expect(Card.counts(1, 950)):toBe("1 tool · 950 tokens")
		expect(Card.counts(3, 1250000)):toBe("3 tools · 1.3M tokens")
	end)

	it("counts finished todos", function()
		local done, all = Card.progress({
			{ Content = "a", Status = "completed" },
			{ Content = "b", Status = "in_progress" },
			{ Content = "c", Status = "pending" },
		})
		expect(done):toBe(1)
		expect(all):toBe(3)
	end)
end)

describe("the card", function()
	local h: H7TestHarness
	local s: FakeSession
	local win: FakeWindow

	local function startTask(id: string, name: string): FakeSubagent
		local agent = s:AddAgent({ Id = id, Name = name })
		h:Fire("Sessions.ToolCalled", s, {
			Id = id,
			Name = "Task",
			Kind = "agent",
			Verb = "Task",
			Target = name,
			Input = {},
			AtMs = h.Clock:Now(),
		})
		return agent
	end

	beforeEach(function()
		h = H7Test.new()
		s = h:Session({ Cwd = "/repo" })
		win = h:Window({ Columns = 72, Rows = 20, Session = s })
		h:Start()
	end)

	it("follows the subagent while it runs", function()
		local agent = startTask("toolu_1", "fix flaky lexer test")
		agent:Set("Action", "Read crates/parser/src/lexer.rs")
		agent:Set("Tools", 14)
		agent:Set("Tokens", 8200)
		h.Clock:Advance(72000)
		local text = win:Transcript()
		expect(text):toContain("Task · fix flaky lexer test")
		expect(text):toContain("running 1:12 · Read crates/parser/src/lexer.rs")
		expect(text):toContain("14 tools · 8.2k tokens")
		expect(text).never:toContain("todos")
	end)

	it("shows a waiting subagent", function()
		local agent = startTask("toolu_2", "migrate config")
		agent:Set("State", "waiting")
		expect(win:Transcript()):toContain("◆ waiting for you")
	end)

	it("folds to one line when done", function()
		local agent = startTask("toolu_3", "write the changelog")
		agent:Set("Tools", 31)
		h.Clock:Advance(220000)
		agent:Set("EndedAtMs", h.Clock:Now())
		agent:Set("Result", "Added 0.5.0 notes")
		agent:Set("State", "done")
		expect(win:Transcript()):toContain("✓ Task write the changelog · 3:40 · 31 tools · 0 tokens · Added 0.5.0 notes")
	end)

	it("opens the subagent on enter", function()
		startTask("toolu_4", "audit hub.rs")
		win:FocusRow("toolu_4")
		win:Press("enter")
		expect(win.Actions[1]):toBe("agent " .. s.Id .. " toolu_4")
	end)
end)
