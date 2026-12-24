--!strict
-- OS notifications.
local Text = require("../src/text")

describe("the words", function()
	it("reads quiet hours, across midnight too", function()
		expect(Text.quietAt("22:00-08:00", 23 * 60)):toBe(true)
		expect(Text.quietAt("22:00-08:00", 7 * 60 + 59)):toBe(true)
		expect(Text.quietAt("22:00-08:00", 8 * 60)):toBe(false)
		expect(Text.quietAt("12:00-13:00", 12 * 60 + 30)):toBe(true)
		expect(Text.quietAt("", 0)):toBe(false)
		expect(Text.quietAt("25:00-08:00", 0)):toBe(false)
		expect(Text.quietAt("10:00-10:00", 10 * 60)):toBe(false)
	end)

	it("cuts text without breaking a character", function()
		expect(Text.cut("héllo", 3)):toBe("hé…")
		expect(Text.cut("short", 10)):toBe("short")
		expect(Text.firstLine("  one\ntwo", 10)):toBe("one")
	end)

	it("says how long a turn took", function()
		expect(Text.took(42000)):toBe("42s")
		expect(Text.took(72000)):toBe("1m 12s")
		expect(Text.took(7500000)):toBe("2h 5m")
	end)
end)

describe("notes", function()
	local h: H7TestHarness
	local s: FakeSession

	beforeEach(function()
		h = H7Test.new()
		s = h:Session({ Cwd = "/w/h7", Title = "fix the secret leak" })
	end)

	local function turn(ms: number, result: { [string]: any }?)
		h:Fire("Sessions.TurnStarted", s)
		h.Clock:Advance(ms)
		local r: { [string]: any } =
			{ Id = "t" .. h.Clock:Now(), AtMs = h.Clock:Now(), IsError = false, Interrupted = false }
		for k, v in result or {} do
			r[k] = v
		end
		h:Fire("Sessions.TurnEnded", s, r)
	end

	-- parity: P-NOTIFY-01
	it("tells you an approval still waits after needs_you_after_s", function()
		h:Start()
		local p = h:Approval(s, { Tool = { Name = "Bash", Target = "cargo test" } })
		h.Clock:Advance(14000)
		expect(#h.Notes):toBe(0)
		h.Clock:Advance(1000)
		expect(#h.Notes):toBe(1)
		local note = h.Notes[1]
		expect(note.Title):toBe("h7 needs you")
		expect(note.Body):toBe("Allow Bash?")
		expect(note.Urgency):toBe("critical")
		expect(note.Tag):toBe("h7-s1")
		expect(note.Session):toBe(s)
		h:ResolveApproval(p, "allowed")
	end)

	it("says nothing for an approval answered in time", function()
		h:Start()
		local p = h:Approval(s, { Tool = { Name = "Bash" } })
		h.Clock:Advance(5000)
		h:ResolveApproval(p, "allowed")
		h.Clock:Advance(20000)
		expect(#h.Notes):toBe(0)
	end)

	it("says nothing for an approval on screen that you look at", function()
		local win = h:Window({ Session = s })
		h:Start()
		local p = h:Approval(s, { Tool = { Name = "Bash" } })
		h:SeeApproval(p)
		h.Clock:Advance(15000)
		expect(#h.Notes):toBe(0)

		-- Seen, but you walked away: it waits for you all the same.
		local q = h:Approval(s, { Tool = { Name = "Edit" } })
		h:SeeApproval(q)
		win.Focused:Set(false)
		h.Clock:Advance(15000)
		expect(#h.Notes):toBe(1)
		expect(h.Notes[1].Body):toBe("Allow Edit?")
	end)

	it("tells you about a question, its text only with previews", function()
		h:Start()
		local input = { questions = { { question = "Which database?" } } }
		h:Approval(s, { Tool = { Name = "AskUserQuestion", Kind = "other", Input = input } })
		h.Clock:Advance(15000)
		expect(h.Notes[1].Title):toBe("h7 has a question")
		expect(h.Notes[1].Body):toBe("Claude asks you something")

		h:SetSetting("previews", true)
		h:Approval(s, { Tool = { Name = "AskUserQuestion", Kind = "other", Input = input } })
		h.Clock:Advance(15000)
		expect(h.Notes[2].Body):toBe("Which database?")
	end)

	-- parity: P-NOTIFY-02
	it("tells you a long turn finished while nobody looks", function()
		h:Start()
		turn(72000, { DurationMs = 72000, LastText = "All green." })
		expect(#h.Notes):toBe(1)
		expect(h.Notes[1].Title):toBe("h7 finished")
		expect(h.Notes[1].Body):toBe("Done after 1m 12s")
		expect(h.Notes[1].Urgency):toBe("normal")
	end)

	it("times a turn that reports no duration, and skips short ones", function()
		h:Start()
		turn(10000)
		expect(#h.Notes):toBe(0)
		h.Clock:Advance(20000)
		turn(45000)
		expect(h.Notes[1].Body):toBe("Done after 45s")
	end)

	it("says nothing about a turn you look at, unless when_looking", function()
		local win = h:Window({ Session = s })
		h:Start()
		turn(60000)
		expect(#h.Notes):toBe(0)

		-- Idle for over two minutes: nobody looks.
		win.IdleMs:Set(130000)
		turn(60000)
		expect(#h.Notes):toBe(1)

		win.IdleMs:Set(0)
		h:SetSetting("when_looking", true)
		h.Clock:Advance(20000)
		turn(60000)
		expect(#h.Notes):toBe(2)
	end)

	-- parity: P-NOTIFY-03
	it("tells you a turn failed or the agent stopped mid-turn", function()
		h:Start()
		h:Fire("Sessions.TurnStarted", s)
		h:Fire("Sessions.Notice", s, { Level = "error", Text = "API error 529" })
		h:Fire("Sessions.TurnEnded", s, { Id = "t1", AtMs = 0, IsError = true, Interrupted = false })
		expect(h.Notes[1].Title):toBe("h7 failed")
		expect(h.Notes[1].Body):toBe("The turn ended with an error")

		-- Core sends every notice as "info" today: no reason, even with previews.
		h:SetSetting("previews", true)
		h.Clock:Advance(20000)
		h:Fire("Sessions.TurnStarted", s)
		h:Fire("Sessions.Notice", s, { Level = "info", Text = "compacting" })
		h:Fire("Sessions.TurnEnded", s, { Id = "t2", AtMs = 0, IsError = true, Interrupted = false })
		expect(h.Notes[2].Body):toBe("The turn ended with an error")
		h.Clock:Advance(20000)
		h:Fire("Sessions.TurnStarted", s)
		h:Fire("Sessions.Notice", s, { Level = "error", Text = "API error 529" })
		h:Fire("Sessions.TurnEnded", s, { Id = "t3", AtMs = 0, IsError = true, Interrupted = false })
		expect(h.Notes[3].Body):toBe("API error 529")
		h:SetSetting("previews", false)

		h.Clock:Advance(20000)
		h:Fire("Sessions.TurnStarted", s)
		h:Fire("Sessions.Ended", s, "exit code 1")
		expect(h.Notes[4].Title):toBe("h7 stopped")
		expect(h.Notes[4].Body):toBe("Claude stopped mid-turn")
	end)

	it("says nothing when you stop a turn, or when an idle thread ends", function()
		h:Start()
		turn(60000, { Interrupted = true })
		h:Fire("Sessions.Ended", s, "closed")
		expect(#h.Notes):toBe(0)
	end)

	it("says nothing when you close a thread in the middle of a turn", function()
		h:Start()
		h:Fire("Sessions.TurnStarted", s)
		h.Clock:Advance(60000)
		h:Fire("Sessions.Ended", s, "closed")
		h:Fire("Sessions.Closed", s)
		expect(#h.Notes):toBe(0)
	end)

	-- parity: P-NOTIFY-04
	it("sends nothing in quiet hours", function()
		h:Start()
		local function minute(): number
			local t = os.date("*t", h.Clock:Now() // 1000)
			return t.hour * 60 + t.min
		end
		local function at(m: number): string
			m %= 24 * 60
			return string.format("%02d:%02d", m // 60, m % 60)
		end
		local now = minute()
		h:SetSetting("quiet_hours", at(now - 60) .. "-" .. at(now + 60))
		local p = h:Approval(s, { Tool = { Name = "Bash" } })
		h.Clock:Advance(15000)
		turn(60000)
		expect(#h.Notes):toBe(0)
		h:ResolveApproval(p, "denied")

		h:SetSetting("quiet_hours", at(now + 120) .. "-" .. at(now + 180))
		h.Clock:Advance(20000)
		turn(60000)
		expect(#h.Notes):toBe(1)
	end)

	-- parity: P-NOTIFY-05
	it("keeps titles, commands, questions and replies out without previews", function()
		h:Start()
		h:Approval(s, { Tool = { Name = "Bash", Target = "curl -H 'token: abc' x" } })
		h.Clock:Advance(15000)
		h.Clock:Advance(20000)
		turn(60000, { LastText = "The secret is 42" })
		h.Clock:Advance(20000)
		h:Fire("Sessions.TurnStarted", s)
		h:Fire("Sessions.Notice", s, { Level = "error", Text = "token abc refused" })
		h:Fire("Sessions.TurnEnded", s, { Id = "t9", AtMs = 0, IsError = true, Interrupted = false })
		expect(#h.Notes):toBe(3)
		for _, note in h.Notes do
			local all = note.Title .. " " .. note.Body
			for _, secret in { "secret", "leak", "token", "abc", "curl", "42" } do
				expect(string.find(all, secret, 1, true)):toBeNil()
			end
		end

		h:SetSetting("previews", true)
		h.Clock:Advance(20000)
		turn(60000, { LastText = "All green." })
		expect(h.Notes[4].Title):toBe("fix the secret leak finished")
		expect(h.Notes[4].Body):toBe("Done after 1m 0s: All green.")
	end)

	it("names a thread by the name you gave it", function()
		s:Set("Name", "release")
		h:Start()
		turn(60000)
		expect(h.Notes[1].Title):toBe("release finished")
	end)

	-- parity: P-NOTIFY-06
	it("drops a second note within 10 s for one thread; critical always passes", function()
		h:Start()
		turn(60000)
		h:Fire("Sessions.TurnStarted", s)
		h:Fire("Sessions.TurnEnded", s, { Id = "t2", AtMs = 0, IsError = true, Interrupted = false })
		expect(#h.Notes):toBe(1)

		h:SetSetting("needs_you_after_s", 0)
		h:Approval(s, { Tool = { Name = "Bash" } })
		h.Clock:Advance(0)
		expect(#h.Notes):toBe(2)
		expect(h.Notes[2].Urgency):toBe("critical")
	end)

	it("tells you at 95% of a usage limit and when it resets", function()
		h:Start()
		s:Set("Limits", { Session = 0.9, Limited = false })
		expect(#h.Notes):toBe(0)
		s:Set("Limits", { Session = 0.96, Limited = false })
		expect(h.Notes[1].Title):toBe("Usage at 96%")
		expect(h.Notes[1].Body):toBe("of the 5-hour limit")
		s:Set("Limits", { Session = 1, Limited = true })
		h.Clock:Advance(20000)
		s:Set("Limits", { Session = 0, Limited = false })
		expect(h.Notes[2].Title):toBe("Usage limit reset")

		h:SetSetting("limits", false)
		h.Clock:Advance(20000)
		s:Set("Limits", { Weekly = 0.97, Limited = false })
		expect(#h.Notes):toBe(2)
	end)

	it("does not call a closed limited thread a reset", function()
		local other = h:Session({ Cwd = "/w/api" })
		h:Start()
		other:Set("Limits", { Session = 1, Limited = true })
		s:Set("Limits", { Session = 0.5, Limited = false })
		h.Clock:Advance(20000)
		h:Fire("Sessions.Closed", other)
		h.Clock:Advance(20000)
		expect(#h.Notes):toBe(1)
		expect(h.Notes[1].Title):toBe("Usage at 100%")

		-- A thread still open that is no longer limited: that is a reset.
		s:Set("Limits", { Session = 1, Limited = true })
		expect(h.Notes[2].Title):toBe("Usage at 100%")
		h.Clock:Advance(20000)
		s:Set("Limits", { Session = 0, Limited = false })
		expect(h.Notes[3].Title):toBe("Usage limit reset")
	end)
end)
