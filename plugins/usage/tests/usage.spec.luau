--!strict
local Prices = require("../src/prices")
local Report = require("../src/report")

local DAY = 86400000

local function row(day: string, model: string, input: number, output: number): UsageRow
	return {
		Day = day,
		Model = model,
		Backend = "claude",
		InputTokens = input,
		OutputTokens = output,
		CacheCreationTokens = 0,
		CacheReadTokens = 0,
	}
end

describe("prices", function()
	it("matches the longest model prefix", function()
		expect(Prices.find("claude-opus-4-8-20260101") ~= nil):toBe(true)
		expect(Prices.cost(row("2026-12-01", "claude-sonnet-4-1", 1e6, 1e6))):toBe(18)
		expect(Prices.cost(row("2026-12-01", "some-other-model", 1, 1))):toBeNil()
	end)
end)

describe("report", function()
	it("writes token counts short", function()
		expect(Report.short(950)):toBe("950")
		expect(Report.short(12300)):toBe("12k")
		expect(Report.short(1234)):toBe("1.2k")
		expect(Report.short(3.4e6)):toBe("3.4M")
	end)

	it("marks estimates and missing prices", function()
		expect(Report.money({ cost = 1.5, estimated = true, partial = false })):toBe("est. $1.50")
		expect(Report.money({ cost = 1.5, estimated = false, partial = true })):toBe("$1.50+")
		expect(Report.money({ cost = nil, estimated = false, partial = true })):toBe("?")
	end)

	-- The h7/store_quota cleanup: a resumed old thread is among the oldest in
	-- "chats" until its turn is recorded, and must not lose its totals.
	it("picks the oldest threads to forget, never the current one", function()
		local times = { resumed = 1, b = 2, a = 2, new = 9 }
		expect(table.concat(Report.oldest(times, 2, "resumed"), ",")):toBe("a,b")
		expect(table.concat(Report.oldest(times, 2, nil), ",")):toBe("resumed,a")
		expect(#Report.oldest(times, 50, "resumed")):toBe(3)
	end)

	-- A store that holds at most room keys.
	local function store(room: number)
		local data: { [string]: any } = {}
		local s: any = { room = room }
		function s.Set(_self: any, key: string, value: any): (boolean, H7Error?)
			local count = 0
			for k in data do
				count += if k == key then 0 else 1
			end
			if count >= s.room then
				return false, { code = "h7/store_quota", message = "the plugin's store would exceed its quota" }
			end
			data[key] = value
			return true, nil
		end
		return s, data
	end

	it("makes room once when the store is full", function()
		local s, data = store(1)
		expect(Report.setOrMakeRoom(s, "a", 1, function() end)):toBe(true)
		local made = 0
		expect(Report.setOrMakeRoom(s, "b", 2, function()
			made += 1
			data.a = nil
		end)):toBe(true)
		expect(made):toBe(1)
		expect(data.b):toBe(2)
		-- No room made: false, and the store keeps what it had.
		expect(Report.setOrMakeRoom(s, "c", 3, function()
			made += 1
		end)):toBe(false)
		expect(made):toBe(2)
		expect(data.c):toBeNil()
	end)
end)

describe("the plugin", function()
	local h: H7TestHarness
	local s: FakeSession
	local w: FakeWindow

	local function turn(id: string, cost: number, model: string?)
		h:Fire("Sessions.TurnEnded", s, {
			Id = id,
			AtMs = h.Clock:Now(),
			IsError = false,
			Interrupted = false,
			DurationMs = 1500,
			Model = model or "claude-opus-5-5",
			CostUsd = cost,
			InputTokens = 1000,
			OutputTokens = 200,
			CacheReadTokens = 0,
			CacheCreationTokens = 0,
		})
	end

	beforeEach(function()
		h = H7Test.new()
		h.Clock:Advance(400 * DAY)
		h.History:SetUsage({
			row("2026-12-20", "claude-opus-5-5", 2e6, 1e5),
			row("2026-12-21", "claude-opus-5-5", 1e6, 1e5),
			row("2026-12-21", "claude-haiku-5-5", 3e5, 1e4),
		})
		s = h:Session({ Cwd = "/work/api", ChatId = "chat-1", Name = "Fix login" })
		w = h:Window({ Session = s })
		h:Start()
	end)

	-- parity: P-USAGE-01
	it("/usage shows 30 days by day, newest first", function()
		w:Command("/usage")
		local front = w:Front()
		expect(front):toContain("30 days · by day · 3.5M tokens · est. $")
		expect(front):toContain("[Day] Model  Thread  Plugins  Limits")
		local newest = string.find(front, "2026-12-21", 1, true)
		local older = string.find(front, "2026-12-20", 1, true)
		expect(newest ~= nil and older ~= nil and newest < older):toBe(true)
		expect(h.History.Calls[1]):toBe("Usage")
	end)

	-- parity: P-USAGE-01
	it("/usage 7 shows 7 days, and /usage x warns", function()
		w:Command("/usage 7")
		expect(w:Front()):toContain("7 days · by day")
		w:Press("esc")
		expect(w:Front()):toBe("")
		w:Command("/usage x")
		expect(w.Toasts[1]):toBe("usage: give a whole number of days, e.g. /usage 7")
		expect(w:Front()):toBe("")
	end)

	-- parity: P-USAGE-02
	it("tab moves day, model, thread, plugins, limits, and back to day", function()
		w:Command("/usage")
		w:Press("tab")
		local front = w:Front()
		expect(front):toContain(" Day [Model] Thread")
		expect(front):toContain("30 days · by model")
		-- Most tokens first.
		local opus = string.find(front, "claude-opus-5-5", 1, true)
		local haiku = string.find(front, "claude-haiku-5-5", 1, true)
		expect(opus ~= nil and haiku ~= nil and opus < haiku):toBe(true)
		w:Press("tab")
		expect(w:Front()):toContain("[Thread]")
		w:Press("tab")
		expect(w:Front()):toContain("[Plugins]")
		w:Press("tab")
		expect(w:Front()):toContain("[Limits]")
		w:Press("tab")
		expect(w:Front()):toContain("[Day]")
	end)

	-- parity: P-USAGE-02
	it("Enter on a thread shows its last 50 turns, newest first, and Esc goes back", function()
		for i = 1, 55 do
			turn("t" .. i, 0.01 * i)
		end
		turn("t55", 0.55) -- a replayed turn counts once
		w:Command("/usage")
		w:Press("tab")
		w:Press("tab")
		local list = w:Front()
		expect(list):toContain("▶ Fix login")
		expect(list):toContain("55 turns")
		expect(list):toContain("$15.40")
		w:Press("enter")
		local turns = w:Front()
		expect(turns):toContain("Fix login · last 50 turns")
		local _, count = string.gsub(turns, "claude%-opus%-5%-5", "")
		expect(count):toBe(50)
		expect(turns):toContain("$0.5500")
		expect(turns).never:toContain("$0.0500")
		local newest = string.find(turns, "$0.5500", 1, true)
		local older = string.find(turns, "$0.5400", 1, true)
		expect(newest ~= nil and older ~= nil and newest < older):toBe(true)
		w:Press("esc")
		expect(w:Front()):toContain("[Thread]")
	end)

	-- parity: P-USAGE-02
	it("r reads the history again", function()
		w:Command("/usage")
		expect(w:Front()).never:toContain("2026-12-22")
		h.History:SetUsage({ row("2026-12-22", "claude-opus-5-5", 5e5, 1e4) })
		w:Press("r")
		expect(w:Front()):toContain("2026-12-22")
		expect(#h.History.Calls >= 3):toBe(true)
	end)

	it("counts the turns of a new chat that end before it has an id", function()
		local named = s
		s = h:Session({ Cwd = "/work/api", ChatId = "chat-2", Name = "New one" })
		s:Set("ChatId", nil)
		turn("t1", 0.25)
		turn("t2", 0.5)
		s:Set("ChatId", "chat-2")
		h.Clock:Advance(0)
		s = named
		w:Command("/usage")
		w:Press("tab")
		w:Press("tab")
		expect(w:Front()):toContain("New one")
		expect(w:Front()):toContain("2 turns")
	end)

	it("keeps thread costs across a restart", function()
		turn("t1", 0.25)
		h:Restart()
		turn("t2", 0.5)
		w:Command("/usage")
		w:Press("tab")
		w:Press("tab")
		expect(w:Front()):toContain("2 turns")
		expect(w:Front()):toContain("$0.75")
	end)

	-- parity: P-USAGE-03
	it("the Plugins tab shows model calls per plugin", function()
		h.History:SetPluginUsage({
			{
				Day = "2026-12-21",
				Plugin = "autotitle",
				Model = "haiku",
				Calls = 41,
				InputTokens = 30000,
				OutputTokens = 400,
				CostUsd = 0.04,
			},
			{
				Day = "2026-12-21",
				Plugin = "thinking",
				Model = "haiku",
				Calls = 3,
				InputTokens = 2000,
				OutputTokens = 40,
				CostUsd = 0.003,
			},
		})
		w:Command("/usage")
		for _ = 1, 3 do
			w:Press("tab")
		end
		local front = w:Front()
		expect(front):toContain("[Plugins]")
		expect(front):toContain("▶ autotitle  41 calls   30k  est. $0.04")
		expect(front):toContain("  thinking   3 calls  2.0k  est. $0.00")
		expect(h.History.Calls[2]):toBe("PluginUsage")
	end)

	it("the Limits tab shows the 5-hour and weekly windows with their resets", function()
		s:Set("Limits", {
			Session = 0.82,
			Weekly = 0.4,
			SessionResetsAtMs = (400 * DAY) + 3 * 3600000,
			WeeklyResetsAtMs = (402 * DAY),
			Limited = false,
		})
		w:Command("/usage")
		for _ = 1, 4 do
			w:Press("tab")
		end
		local front = w:Front()
		expect(front):toContain("5-hour  ▰▰▰▰▰▰▰▰▱▱  82%  resets 03:00")
		expect(front):toContain("weekly  ▰▰▰▰▱▱▱▱▱▱  40%  resets 00:00")
		s:Set("Limits", { Session = 1, ResetsAtMs = (400 * DAY) + 3 * 3600000, Limited = true })
		expect(w:Front()):toContain("limited · resets 03:00")
	end)

	it("the Limits tab says when no limit is known", function()
		w:Command("/usage")
		for _ = 1, 4 do
			w:Press("tab")
		end
		expect(w:Front()):toContain("no plan limits known")
	end)

	local function limitsTab(): string
		w:Command("/usage")
		for _ = 1, 4 do
			w:Press("tab")
		end
		return w:Front()
	end

	it("the Limits tab asks Claude, with no turn needed, and r asks again", function()
		h.Backends:SetUsage("claude", { Session = 0.25, Weekly = 0.41, Limited = false })
		local front = limitsTab()
		expect(front):toMatch("5%-hour .* 25%%")
		expect(front):toMatch("weekly .* 41%%")
		h.Backends:SetUsage("claude", { Session = 0.3, Weekly = 0.42, Limited = false })
		w:Press("r")
		expect(w:Front()):toMatch("5%-hour .* 30%%")
	end)

	local function codex(): BackendInfo
		local info: any = table.clone((h.Backends :: any)._all[1])
		info.Id, info.Name = "codex", "Codex CLI"
		return info
	end

	it("each agent's limits have its name, and one that fails does not hide the other", function()
		h.Backends:Set(codex())
		h.Backends:SetUsage("claude", { Session = 0.25, Limited = false })
		h.Backends:SetUsage("codex", { Session = 1, Limited = true })
		local front = limitsTab()
		expect(front):toMatch("Claude Code · 5%-hour .* 25%%")
		expect(front):toMatch("Codex CLI · 5%-hour .* 100%%")
		expect(front):toContain("Codex CLI · limited")
		expect(front).never:toContain("Claude Code · limited")
		w:Press("esc")
		h.Backends:SetUsage("codex", "Codex CLI: signed out")
		front = limitsTab()
		expect(front):toMatch("Claude Code · 5%-hour .* 25%%")
		expect(front):toContain("Codex CLI: signed out")
	end)

	it("a Codex thread's limits are never shown as Claude's", function()
		h.Backends:Set(codex())
		h:Session({ Cwd = "/work/b", Backend = "codex" }):Set("Limits", { Session = 0.9, Limited = false })
		local front = limitsTab()
		expect(front):toMatch("Codex CLI · 5%-hour .* 90%%")
		expect(front).never:toContain("Claude Code · 5-hour")
	end)
end)

describe("a 0.4 home", function()
	it("keeps its thread costs and last turns, taken in once", function()
		local h = H7Test.new()
		h.Clock:Advance(400 * DAY)
		local now = h.Clock:Now()
		local function v1turn(id: string, at: number, cost: number)
			return {
				id = id,
				at_ms = at,
				cost = cost,
				ms = 1000,
				model = "claude-opus-4-1",
				input = 500,
				output = 100,
				cache = 0,
			}
		end
		-- v1's store as 0.4 left it, before the migration from 0.
		h:SetStore("v1", 0, {
			["chat/chat-1"] = {
				name = "Fix login",
				cost = 1.25,
				turns = 2,
				input = 1000,
				output = 200,
				cache_read = 0,
				cache_write = 0,
				first_ms = now - 2 * DAY,
				last_ms = now - DAY,
				recent = { v1turn("a", now - 2 * DAY, 0.5), v1turn("b", now - DAY, 0.75) },
			},
			["chat/broken"] = "not a thread",
			stray = 1,
		})
		local s = h:Session({ Cwd = "/work/api", ChatId = "chat-1", Name = "Fix login" })
		local w = h:Window({ Session = s })
		h:Start()
		expect(h:Store("v1")):toEqual({})

		h:Restart()
		w:Command("/usage")
		w:Press("tab")
		w:Press("tab")
		local list = w:Front()
		expect(list):toContain("Fix login")
		expect(list):toContain("2 turns")
		expect(list):toContain("$1.25")
		w:Press("enter")
		local turns = w:Front()
		expect(turns):toContain("$0.7500")
		expect(turns):toContain("$0.5000")
	end)
end)
