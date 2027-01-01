--!strict
-- OS notifications.
local Json = require("../src/json")
local Text = require("../src/text")
local Watch = require("../src/watch")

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

describe("json", function()
	it("reads the log's JSON", function()
		local v = Json.decode("{\"a\":\"x\\u00e9\\n\",\"b\":[1,-2.5e1,true,null],\"c\":{},\"d\":\"12\"}")
		expect(v.a):toBe("xé\n")
		expect(v.b[1]):toBe(1)
		expect(v.b[2]):toBe(-25)
		expect(v.b[3]):toBe(true)
		expect(v.d):toBe("12")
	end)

	it("says why it cannot read", function()
		local v, err = Json.decode("{\"a\":")
		expect(v):toBeNil()
		expect(err).never:toBeNil()
		expect((Json.decode("[1] 2"))):toBeNil()
	end)
end)

describe("notes", function()
	local T = "node/thread/1"
	local function opts(): Watch.Options
		return { needsYou = true, finished = true, finishedAfterS = 30, errors = true, limits = true, previews = false }
	end
	-- One entry, live; the notes it calls for.
	local function feed(s: Watch.State, kind: string, data: any, at: number?, o: Watch.Options?): { Watch.Action }
		return Watch.apply(s, T, kind, data, at or 0, true, o or opts())
	end
	local function started(): Watch.State
		local s = Watch.new()
		Watch.apply(s, T, "thread.created", { cwd = "/home/me/proj", title = "Fix the bug" }, 0, false, opts())
		return s
	end

	it("waits on an approval, then tells you while it still waits", function()
		local s = started()
		local out = feed(
			s,
			"thread.approval_needed",
			{ request_id = "r1", tool = "Bash", input_json = "{\"command\":\"rm x\"}" }
		)
		expect(out[1].Wait):toBe("r1")
		local note = Watch.needs(s, T, "r1", false) :: Watch.Note
		expect(note.Title):toBe("proj needs you")
		expect(note.Body):toBe("Allow Bash?")
		expect(note.Urgency):toBe("critical")
		expect((Watch.needs(s, T, "r1", true) :: Watch.Note).Body):toBe("Allow Bash: rm x?")
	end)

	it("says nothing for an approval answered or cancelled in time", function()
		local s = started()
		feed(s, "thread.approval_needed", { request_id = "r1", tool = "Bash", input_json = "{}" })
		feed(s, "thread.approval", { request_id = "r1", decision = "allow" })
		expect(Watch.needs(s, T, "r1", false)):toBeNil()
		feed(s, "thread.question", { request_id = "q1", questions = { { question = "Which?" } } })
		feed(s, "thread.approval_cancelled", { request_id = "q1" })
		expect(Watch.needs(s, T, "q1", false)):toBeNil()
	end)

	it("tells you about a question, its text only with previews", function()
		local s = started()
		feed(s, "thread.question", { request_id = "q1", questions = { { question = "Which one?" } } })
		expect((Watch.needs(s, T, "q1", false) :: Watch.Note).Body):toBe("The agent asks you something")
		expect((Watch.needs(s, T, "q1", true) :: Watch.Note).Body):toBe("Which one?")
		expect((Watch.needs(s, T, "q1", true) :: Watch.Note).Title):toBe("Fix the bug has a question")
	end)

	it("waits on nothing when needs_you is off", function()
		local o = opts()
		o.needsYou = false
		expect(#feed(started(), "thread.approval_needed", { request_id = "r1", tool = "Bash" }, 0, o)):toBe(0)
	end)

	it("tells you a long turn finished, and times one that reports no duration", function()
		local s = started()
		feed(s, "thread.turn_started", {}, 1000)
		local out = feed(s, "thread.turn_ended", { status = "completed", duration_ms = "45000" }, 46000)
		expect((out[1].Note :: Watch.Note).Title):toBe("proj finished")
		expect((out[1].Note :: Watch.Note).Body):toBe("Done after 45s")
		feed(s, "thread.turn_started", {}, 100000)
		out = feed(s, "thread.turn_ended", { status = "completed", duration_ms = "0" }, 172000)
		expect((out[1].Note :: Watch.Note).Body):toBe("Done after 1m 12s")
		feed(s, "thread.turn_started", {}, 200000)
		expect(#feed(s, "thread.turn_ended", { status = "completed", duration_ms = "5000" }, 205000)):toBe(0)
	end)

	it("adds the reply's first line with previews", function()
		local o = opts()
		o.previews = true
		local s = started()
		feed(s, "thread.turn_started", {}, 0, o)
		feed(s, "thread.text", { text = "All done.\nMore" }, 0, o)
		local out = feed(s, "thread.turn_ended", { status = "completed", duration_ms = "40000" }, 40000, o)
		expect((out[1].Note :: Watch.Note).Title):toBe("Fix the bug finished")
		expect((out[1].Note :: Watch.Note).Body):toBe("Done after 40s: All done.")
	end)

	it("tells you a turn failed, with the reason only with previews", function()
		local s = started()
		feed(s, "thread.turn_started", {})
		feed(s, "thread.notice", { level = "error", text = "API down" })
		local out = feed(s, "thread.turn_ended", { status = "failed", duration_ms = "1" })
		expect((out[1].Note :: Watch.Note).Title):toBe("proj failed")
		expect((out[1].Note :: Watch.Note).Body):toBe("The turn ended with an error")
	end)

	it("says nothing when you stop a turn", function()
		local s = started()
		feed(s, "thread.turn_started", {})
		expect(#feed(s, "thread.turn_ended", { status = "interrupted", duration_ms = "99000" })):toBe(0)
	end)

	it("tells you the agent stopped mid-turn, not when you close a thread", function()
		local s = started()
		feed(s, "thread.turn_started", {})
		local out = feed(s, "thread.closed", { reason = "agent exited" })
		expect((out[1].Note :: Watch.Note).Title):toBe("proj stopped")
		s = started()
		feed(s, "thread.turn_started", {})
		expect(#feed(s, "thread.closed", { reason = "closed" })):toBe(0)
		expect(#feed(started(), "thread.closed", { reason = "agent exited" })):toBe(0)
	end)

	it("names a thread by the name you gave it", function()
		local s = started()
		feed(s, "thread.renamed", { title = "Release" })
		feed(s, "thread.turn_started", {})
		local out = feed(s, "thread.turn_ended", { status = "failed" })
		expect((out[1].Note :: Watch.Note).Title):toBe("Release failed")
	end)

	it("sends nothing for history", function()
		local s = Watch.new()
		local out = Watch.apply(s, T, "thread.turn_ended", { status = "failed" }, 0, false, opts())
		expect(#out):toBe(0)
		expect(#Watch.apply(s, T, "thread.approval_needed", { request_id = "r" }, 0, false, opts())):toBe(0)
		-- A request from history still waiting is still pending.
		expect(Watch.needs(s, T, "r", false)).never:toBeNil()
	end)

	it("tells you at 95% of a usage limit and when it resets", function()
		local s = started()
		expect(#feed(s, "thread.limits", { session = 0.5, weekly = 0.2, limited = false })):toBe(0)
		local out = feed(s, "thread.limits", { session = 0.96, weekly = 0.2, limited = false })
		expect((out[1].Note :: Watch.Note).Title):toBe("Usage at 96%")
		expect((out[1].Note :: Watch.Note).Body):toBe("of the 5-hour limit")
		out = feed(s, "thread.limits", { session = 0.97, weekly = 0.96, limited = true })
		expect((out[1].Note :: Watch.Note).Body):toBe("of the weekly limit")
		out = feed(s, "thread.limits", { session = 0, weekly = 0.1, limited = false })
		expect((out[1].Note :: Watch.Note).Title):toBe("Usage limit reset")
	end)

	it("does not call a closed limited thread a reset", function()
		local s = started()
		feed(s, "thread.limits", { session = 1, weekly = 0.5, limited = true })
		local out = feed(s, "thread.closed", { reason = "closed" })
		expect(#out):toBe(0)
	end)
end)

describe("notifications on H7", function()
	it("reads a thread again from the start when its log is not where it was", function()
		local T1 = "h7://you/laptop/thread/t1"
		local CREATED = {
			Seq = 1,
			Hash = "h1",
			Kind = "thread.created",
			TimeMs = 0,
			Json = "{\"cwd\":\"/work/api\"}",
			Taint = 0,
		}
		local moved = false
		local h = H7Test.new()
		h:Stub("Threads", "Transcript", function(args)
			if args.AfterSeq == 0 then
				return { CREATED }
			end
			if not moved then
				moved = true
				return H7Test.Error("h7/threads_bad_position", "the log is not where it was")
			end
			return {}
		end)
		h:Start()
		h:Emit("Threads", "Appended", { Thread = T1, Seq = 1, Kind = "thread.created", FromSeq = 0 })
		h:Advance(0)
		local from: { number } = {}
		for _, c in h:Calls("Threads") do
			table.insert(from, c.Args.AfterSeq)
		end
		expect(from):toEqual({ 0, 1, 0, 1 })
		expect(h:Status().Status):toBe("running")
	end)
end)
