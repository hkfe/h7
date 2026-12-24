--!strict
-- The status line.
local Parts = require("../src/parts")

describe("arithmetic", function()
	it("lights at least one cell above 0 and all at 100", function()
		expect(Parts.meterOn(0, 6)):toBe(0)
		expect(Parts.meterOn(1, 6)):toBe(1)
		expect(Parts.meterOn(21, 6)):toBe(1)
		expect(Parts.meterOn(50, 6)):toBe(3)
		expect(Parts.meterOn(100, 6)):toBe(6)
	end)

	it("knows the context share only with a window", function()
		expect(Parts.percent(42000, 200000)):toBe(21)
		expect(Parts.percent(300000, 200000)):toBe(100)
		expect(Parts.percent(12000, 0)):toBeNil()
	end)

	it("finds the latest batch of overlapping subagents", function()
		local batch = Parts.lastBatch({
			{ State = "done", StartedAtMs = 0, EndedAtMs = 10 },
			{ State = "done", StartedAtMs = 20, EndedAtMs = 40 },
			{ State = "failed", StartedAtMs = 30, EndedAtMs = 50 },
		})
		expect(batch):toEqual({ Done = 1, Failed = 1, EndedAtMs = 50 })
		expect(Parts.lastBatch({})):toBeNil()
	end)

	-- parity: P-STATUS-02
	it("keeps a timed part plain until its last fade, then takes it away", function()
		-- Shown for 4 s from 1000; fade_out is 240 ms.
		expect(Parts.phase(1000, 5000, 240)):toBe("shown")
		expect(Parts.phase(2000, 5000, 240)):toBe("shown")
		expect(Parts.phase(4759, 5000, 240)):toBe("shown")
		expect(Parts.phase(4760, 5000, 240)):toBe("fading")
		expect(Parts.phase(4999, 5000, 240)):toBe("fading")
		expect(Parts.phase(5000, 5000, 240)):toBe("gone")
	end)
end)

describe("the status line", function()
	local h: H7TestHarness
	local s: FakeSession
	local win: FakeWindow

	beforeEach(function()
		h = H7Test.new()
		s = h:Session({ Cwd = "/w/h7", Model = "claude-opus-5-5[1m]" })
		win = h:Window({ Session = s })
		-- The agents plugin's keys, as H7 binds them by default.
		h:Bind("agents.threads", { "ctrl+b" })
		h:Bind("agents.plan", { "ctrl+t" })
	end)

	-- parity: P-STATUS-01
	it("shows the model, effort, context, cost and tasks", function()
		s:Set("Effort", "high")
		s:Set("Context", { Used = 42000, Window = 200000 })
		s:Set("CostUsd", 1.84)
		local todos = {}
		for i = 1, 14 do
			table.insert(todos, { Content = "t" .. i, Status = if i <= 2 then "completed" else "pending" })
		end
		s:Set("Todos", todos)
		h:Start()
		expect(win:Bar("status")):toBe("opus 5.5 high · ────── 21% · $1.84 · 2/14 tasks  ctrl+t")
	end)

	it("leaves out the parts with nothing to say", function()
		s:Set("Model", nil)
		h:Start()
		expect(win:Bar("status")):toBe("")
		local home = h:Window({})
		expect(home:Bar("status")):toBe("")
	end)

	-- parity: P-STATUS-02
	it("counts the subagents at work, then the batch for done_seconds", function()
		h:SetSetting("done_seconds", 4)
		h:Start()
		local agents: { FakeSubagent } = {}
		for i = 1, 11 do
			table.insert(agents, s:AddAgent({ Id = "toolu_" .. i, Name = "agent " .. i }))
		end
		agents[10]:Set("State", "waiting")
		agents[11]:Set("State", "waiting")
		expect(win:Bar("status")):toContain("⠋ 9 running · 2 waiting  ctrl+b")

		h.Clock:Advance(60000)
		for i, agent in agents do
			agent:Set("EndedAtMs", h.Clock:Now())
			agent:Set("State", if i == 11 then "failed" else "done")
		end
		expect(win:Bar("status")):toContain("✓ 10 done · 1 failed")
		h.Clock:Advance(1000)
		expect(win:Bar("status")):toContain("✓ 10 done · 1 failed")
		h.Clock:Advance(2900)
		expect(win:Bar("status")):toContain("✓ 10 done")
		h.Clock:Advance(100)
		expect(win:Bar("status")).never:toContain("done")
	end)

	-- parity: P-STATUS-05
	it("shows the goal, then that it was met for done_seconds", function()
		h:SetSetting("done_seconds", 4)
		s:Set("Todos", { { Content = "a", Status = "pending" } })
		h:Start()
		expect(win:Bar("status")).never:toContain("goal")
		for _, state in { "set", "unmet" } do
			s:Set("Goal", { Condition = "tests pass", State = state, AtMs = h.Clock:Now() })
			expect(win:Bar("status")):toBe("opus 5.5 · 0/1 tasks  ctrl+t · ◎ goal")
		end
		s:Set("Goal", { Condition = "tests pass", State = "met", AtMs = h.Clock:Now() })
		expect(win:Bar("status")):toBe("opus 5.5 · 0/1 tasks  ctrl+t · ✓ goal met")
		h.Clock:Advance(3900)
		expect(win:Bar("status")):toContain("✓ goal met")
		h.Clock:Advance(100)
		expect(win:Bar("status")):toBe("opus 5.5 · 0/1 tasks  ctrl+t")
		-- A cleared goal shows nothing.
		s:Set("Goal", { Condition = "tests pass", State = "set", AtMs = h.Clock:Now() })
		expect(win:Bar("status")):toContain("◎ goal")
		s:Set("Goal", { Condition = "tests pass", State = "cleared", AtMs = h.Clock:Now() })
		expect(win:Bar("status")):toBe("opus 5.5 · 0/1 tasks  ctrl+t")
	end)

	it("puts the agents after a bar when other parts show", function()
		s:Set("CostUsd", 0.5)
		h:Start()
		s:AddAgent({ Id = "toolu_1", Name = "one" })
		expect(win:Bar("status")):toBe("opus 5.5 · $0.50   │   ⠋ 1 running  ctrl+b")
	end)

	it("hints the threads and plan keys where the user moved them", function()
		h:Bind("agents.threads", { "ctrl+g" })
		h:Bind("agents.plan", {})
		s:Set("Todos", { { Content = "a", Status = "pending" } })
		h:Start()
		s:AddAgent({ Id = "toolu_1", Name = "one" })
		expect(win:Bar("status")):toBe("opus 5.5 · 0/1 tasks   │   ⠋ 1 running  ctrl+g")
		h:Bind("agents.threads", {})
		h:Bind("agents.plan", { "f6" })
		expect(win:Bar("status")):toBe("opus 5.5 · 0/1 tasks  f6   │   ⠋ 1 running")
	end)

	-- parity: P-STATUS-03
	it("shows the tokens of a reopened chat whose window is unknown", function()
		s:Set("Context", { Used = 12400, Window = 0 })
		h:Start()
		expect(win:Bar("status")):toBe("opus 5.5 · 12k context")
	end)

	-- parity: P-STATUS-04
	it("shows the usage limit from 80%, and when it is reached", function()
		h:Start()
		s:Set("Limits", { Session = 0.7, Limited = false })
		expect(win:Bar("status")):toBe("opus 5.5")
		s:Set("Limits", { Session = 0.82, Limited = false })
		expect(win:Bar("status")):toBe("opus 5.5 · 5h 82%")
		s:Set("Limits", { Session = 0.96, Limited = false })
		expect(win:Bar("status")):toBe("opus 5.5 · 5h 96%")
		-- 14:05 UTC on the fake clock's day.
		s:Set("Limits", { Session = 1, Limited = true, ResetsAtMs = (14 * 60 + 5) * 60000 })
		expect(win:Bar("status")):toBe("opus 5.5 · limited · resets 14:05")
	end)

	it("counts the messages queued for after the turn", function()
		h:Start()
		s:Set("Queued", { "and the tests", "then push" })
		expect(win:Bar("status")):toBe("opus 5.5 · ▤ 2 queued")
	end)

	it("labels other backends' models as they name them", function()
		local codex = h:Session({ Cwd = "/w/h7", Backend = "codex", Model = "gpt-6" })
		local other = h:Window({ Session = codex })
		h:Start()
		expect(other:Bar("status")):toBe("gpt-6")
	end)
end)
