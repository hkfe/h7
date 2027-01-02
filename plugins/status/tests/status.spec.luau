--!strict
-- The status segment on the 0.6 harness: typed thread events (h:Emit)
-- draw it, and a thread's log read back at start fills in what came
-- before. Then the arithmetic, without a window.
local Parts = require("../src/parts")

local T1 = "h7://you/laptop/thread/t1"
local T2 = "h7://you/laptop/thread/t2"

-- What a mount's text nodes say, in order, two cells apart as a client draws a Row.
local function said(h: any, thread: string): string?
	local mount = h:Mount(Parts.id(thread))
	if not mount then
		return nil
	end
	local words = {}
	for _, node in mount.Nodes do
		if node.Component == "text" then
			table.insert(words, node.Text)
		end
	end
	return table.concat(words, "  ")
end

local function turnEnded(context: number, window: number, cost: number?): { [string]: any }
	return {
		Status = "completed",
		Usage = {},
		ContextTokens = context,
		ContextWindow = window,
		CostUsd = cost,
		DurationMs = 1000,
	}
end

-- A fake H7 with no threads yet: logs read back are empty.
local function world(): any
	local h = H7Test.new()
	h:Stub("Threads", "List", {})
	h:Stub("Threads", "Transcript", {})
	return h
end

describe("status on H7", function()
	it("draws the context and the cost when a turn ends", function()
		local h = world()
		h:Start()
		h:Emit(T1, "created", { Backend = "claude", Cwd = "/work" })
		h:Emit(T1, "turn_started", {})
		h:Emit(T1, "turn_ended", turnEnded(42000, 200000, 0.5))
		h:Advance(0)
		local mount = h:Mount(Parts.id(T1))
		assert(mount, "no segment; the plugin's log:\n" .. table.concat(h:Log(), "\n"))
		expect(mount.Slot):toBe("status")
		expect(mount.Target):toBe(T1)
		expect(said(h, T1)):toBe("context 21%  $0.50")
		-- The next turn adds its cost; the context is the latest.
		h:Emit(T1, "turn_ended", turnEnded(100000, 200000, 1.34))
		h:Advance(0)
		expect(said(h, T1)):toBe("context 50%  $1.84")
		expect(h:LastRefusal()):toBeNil()
	end)

	it("draws the account's usage windows once they matter, then that it is limited", function()
		local h = world()
		h:Start()
		h:Emit(T1, "limits", { Session = 0.42, Weekly = 0.18, Limited = false })
		h:Advance(0)
		-- Far from a limit: nothing to say.
		expect(h:Mount(Parts.id(T1))):toBeNil()
		h:Emit(T1, "limits", { Session = 0.82, Weekly = 0.91, Limited = false })
		h:Advance(0)
		expect(said(h, T1)):toBe("5h limit 82%  week limit 91%")
		h:Emit(T1, "limits", { Session = 1, Limited = true })
		h:Advance(0)
		expect(said(h, T1)):toBe("limit reached")
		h:Emit(T1, "limits", { Session = 1, ResetsAtMs = h:Now() + 3600000, Limited = true })
		h:Advance(0)
		expect(said(h, T1)):toMatch("^limit reached, resets %d%d:%d%d$")
	end)

	it("drops the limits when the thread moves to another account", function()
		local h = world()
		h:Start()
		h:Emit(T1, "limits", { Session = 0.82, Limited = false })
		h:Advance(0)
		expect(said(h, T1)):toBe("5h limit 82%")
		-- A new session on the same account keeps them.
		local first = { Backend = "claude" }
		h:Emit(T1, "route_changed", { Route = first, From = first, Kind = "session", By = "test" })
		h:Advance(0)
		expect(said(h, T1)):toBe("5h limit 82%")
		local second = { Backend = "claude", Account = "k7fm2q9x" }
		h:Emit(T1, "route_changed", { Route = second, From = first, Kind = "session", By = "test" })
		h:Advance(0)
		expect(h:Mount(Parts.id(T1))):toBeNil()
		h:Emit(T1, "limits", { Session = 0.8, Limited = false })
		h:Advance(0)
		expect(said(h, T1)):toBe("5h limit 80%")
	end)

	it("takes a limit down once its reset passed", function()
		local h = world()
		h:Start()
		h:Emit(T1, "limits", { Session = 1, ResetsAtMs = h:Now() + 60000, Limited = true })
		h:Emit(T2, "limits", { Session = 1, ResetsAtMs = h:Now() + 30000, Limited = true })
		h:Advance(0)
		h:Advance(29000)
		expect(said(h, T2)):toMatch("^limit reached")
		h:Advance(2000)
		expect(h:Mount(Parts.id(T2))):toBeNil()
		expect(said(h, T1)):toMatch("^limit reached")
		h:Advance(30000)
		expect(h:Mount(Parts.id(T1))):toBeNil()
	end)

	it("reads a thread's log back the first time it hears of it", function()
		local h = world()
		-- The log as H7 reads it back: an older turn, and the one heard live.
		h:Stub("Threads", "Transcript", {
			{
				Seq = 2,
				Kind = "thread.turn_ended",
				TimeMs = 0,
				Json = '{"status":"completed","usage":null,"context_tokens":"30000","context_window":"200000","cost_usd":0.25,"duration_ms":"900"}',
				Taint = 0,
			},
			{
				Seq = 3,
				Kind = "thread.turn_ended",
				TimeMs = 0,
				Json = '{"status":"completed","usage":null,"context_tokens":"60000","context_window":"200000","cost_usd":0.5,"duration_ms":"900"}',
				Taint = 0,
			},
		})
		h:Start()
		h:Emit(T2, "created", { Backend = "claude", Cwd = "/work" })
		h:Emit(T2, "text", { Text = "hello" })
		expect(h:Emit(T2, "turn_ended", turnEnded(60000, 200000, 0.5))):toBe(3)
		h:Advance(0)
		local reads = 0
		for _, c in h:Calls("Threads") do
			if string.match(c.Method, "^[Tt]ranscript$") then
				reads += 1
				expect(c.Args.Thread):toBe(T2)
			end
		end
		expect(reads):toBe(1)
		-- Both turns' cost, the live one counted once; the latest context.
		expect(said(h, T2)):toBe("context 30%  $0.75")
	end)

	it("reads the listed threads back at start", function()
		local h = world()
		h:Stub("Threads", "List", { { Address = T1, HeadSeq = 2, UpdatedMs = 0 } })
		h:Stub("Threads", "Transcript", {
			{
				Seq = 2,
				Kind = "thread.limits",
				TimeMs = 0,
				Json = '{"session":0.97,"weekly":null,"resets_at_ms":null,"limited":false}',
				Taint = 0,
			},
		})
		h:Start()
		h:Advance(0)
		expect(said(h, T1)):toBe("5h limit 97%")
	end)

	it("does not read back a thread listed as closed", function()
		local h = world()
		h:Stub("Threads", "List", { { Address = T1, HeadSeq = 2, UpdatedMs = 0, State = "closed" } })
		h:Start()
		h:Advance(0)
		for _, c in h:Calls("Threads") do
			expect(c.Method).never:toMatch("^[Tt]ranscript$")
		end
		expect(h:Mount(Parts.id(T1))):toBeNil()
	end)

	it("makes room for a new thread past the mounts a plugin may hold", function()
		local h = world()
		h:Start()
		-- More threads than a plugin's 64 mounts. The tree is not read here:
		-- a plugin's UI writes go out 10 a second of real time.
		for i = 1, 65 do
			h:Emit("h7://you/laptop/thread/n" .. i, "turn_ended", turnEnded(0, 0, 0.1))
			h:Advance(0)
		end
		for _, line in h:Log() do
			expect(line).never:toMatch("^error:")
		end
		expect(h:LastRefusal()):toBeNil()
	end)

	it("takes a closed thread's segment down", function()
		local h = world()
		h:Start()
		h:Emit(T1, "turn_ended", turnEnded(0, 0, 0.1))
		h:Advance(0)
		expect(said(h, T1)):toBe("$0.10")
		h:Emit(T1, "closed", { Reason = "done" })
		h:Advance(0)
		expect(h:Mount(Parts.id(T1))):toBeNil()
	end)

	it("hears only the kinds it draws from", function()
		local h = world()
		h:Start()
		h:Emit(T1, "text", { Text = "hello" })
		h:Emit(T1, "usage", { OutputTokens = 1200 })
		h:Advance(0)
		for _, c in h:Calls("Threads") do
			expect(c.Method).never:toMatch("^[Tt]ranscript$")
		end
		expect(h:Mount(Parts.id(T1))):toBeNil()
	end)
end)

describe("arithmetic", function()
	local function clock(_ms: number): string
		return "14:05"
	end

	local function line(s: Parts.State): string
		return Parts.text(Parts.parts(s, clock))
	end

	it("knows the context share only with a window", function()
		expect(Parts.percent(42000, 200000)):toBe(21)
		expect(Parts.percent(300000, 200000)):toBe(100)
		expect(Parts.percent(12000, 0)):toBeNil()
	end)

	-- parity: P-STATUS-03
	it("says how much context without a window", function()
		local s = Parts.new()
		Parts.apply(s, "thread.turn_ended", 3, { ContextTokens = 12000, ContextWindow = 0 })
		expect(line(s)):toBe("context 12k")
	end)

	it("counts a turn's cost once, and keeps the latest context and window", function()
		local s = Parts.new()
		Parts.apply(s, "thread.turn_ended", 9, { ContextTokens = 50000, ContextWindow = 200000, CostUsd = 0.5 })
		-- Read back after the live event: older, and the same turn again.
		Parts.apply(s, "thread.turn_ended", 4, { ContextTokens = 10000, ContextWindow = 100000, CostUsd = 0.25 })
		Parts.apply(s, "thread.turn_ended", 9, { ContextTokens = 50000, ContextWindow = 200000, CostUsd = 0.5 })
		expect(line(s)):toBe("context 25%  $0.75")
		-- A turn with no window keeps the last one.
		Parts.apply(s, "thread.turn_ended", 12, { ContextTokens = 100000, ContextWindow = 0 })
		expect(line(s)):toBe("context 50%  $0.75")
		-- From 80% full it warns.
		Parts.apply(s, "thread.turn_ended", 13, { ContextTokens = 170000, ContextWindow = 200000 })
		expect(line(s)):toBe("context 85%  $0.75")
		expect(Parts.parts(s, clock)[1].Tone):toBe("warn")
	end)

	-- parity: P-STATUS-04
	it("shows a usage window from 75%, warns from 90%, and says when it is limited", function()
		local s = Parts.new()
		Parts.apply(s, "thread.limits", 1, { Session = 0.82, Weekly = 0.3, Limited = false })
		expect(line(s)):toBe("5h limit 82%")
		expect(Parts.parts(s, clock)[1].Tone):toBe("normal")
		Parts.apply(s, "thread.limits", 2, { Session = 0.96, Limited = false })
		expect(Parts.parts(s, clock)[1].Tone):toBe("warn")
		Parts.apply(s, "thread.limits", 3, { Session = 1, ResetsAtMs = 0, Limited = true })
		expect(line(s)):toBe("limit reached, resets 14:05")
		-- An older report does not win.
		Parts.apply(s, "thread.limits", 2, { Session = 0.5, Limited = false })
		expect(line(s)):toBe("limit reached, resets 14:05")
	end)

	it("says when turns go on with paid extra usage", function()
		local s = Parts.new()
		Parts.apply(s, "thread.limits", 1, { Session = 1, Limited = false, PaidExtra = true })
		expect(line(s)):toBe("on extra usage")
	end)

	it("drops the limits of an account the log says it left", function()
		local s = Parts.new()
		Parts.apply(s, "thread.limits", 1, { Session = 0.5, Limited = false })
		local route = { backend = "claude", account = "k7fm2q9x" }
		Parts.apply(s, "thread.route_changed", 2, Parts.fromJson({ route = route, from = { backend = "claude" } }))
		expect(line(s)):toBe("")
	end)

	it("takes down the segment drawn least recently", function()
		expect(Parts.leastRecent({})):toBeNil()
		expect(Parts.leastRecent({ a = 3, b = 1, c = 2 })):toBe("b")
	end)

	it("reads a body from the log's canonical JSON", function()
		local body = Parts.fromJson({ context_tokens = "46000", context_window = "200000", cost_usd = 0.38 })
		expect(body.ContextTokens):toBe(46000)
		expect(body.ContextWindow):toBe(200000)
		expect(body.CostUsd):toBe(0.38)
		expect(body.Limited):toBe(false)
	end)
end)
