--!strict
local Prices = require("../src/prices")
local Report = require("../src/report")

local function row(day: string, model: string, input: number, output: number): HistoryUsageRow
	return {
		Day = day,
		Model = model,
		InputTokens = input,
		OutputTokens = output,
		CacheCreationTokens = 0,
		CacheReadTokens = 0,
		Messages = 1,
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

	it("sums the days from one on, and says nothing used costs nothing", function()
		local rows = { row("2026-12-30", "claude-sonnet-4-1", 1e6, 0), row("2026-12-31", "claude-sonnet-4-1", 1e6, 1e6) }
		local tokens, cost = Report.since(rows, "2026-12-31")
		expect(tokens):toBe(2e6)
		expect(Report.price(cost)):toBe("$18.00")
		local none, free = Report.since(rows, "2027-01-01")
		expect(none):toBe(0)
		expect(Report.price(free)):toBe("$0.00")
	end)

	it("writes a share and a day as people read them", function()
		expect(Report.share(72, 100)):toBe("72%")
		expect(Report.share(1, 1000)):toBe("<1%")
		expect(Report.share(1, 0)):toBe("")
		expect(Report.dayLabel("2027-01-02", "2027-01-02", "2027-01-01")):toBe("today")
		expect(Report.dayLabel("2027-01-01", "2027-01-02", "2027-01-01")):toBe("yesterday")
		expect(Report.dayLabel("2026-12-28", "2027-01-02", "2027-01-01")):toBe("Mon 28 Dec")
	end)

	it("sums H7's reported turns by model, most tokens first, at the agents' own cost", function()
		local function day(model: string, tokens: number, turns: number, cost: number): UsageDayUsage
			return {
				Day = "2026-12-01",
				Model = model,
				InputTokens = tokens,
				OutputTokens = 0,
				CacheReadTokens = 0,
				CacheWriteTokens = 0,
				CostUsd = cost,
				Turns = turns,
			}
		end
		local groups = Report.reported({ day("a", 10, 1, 0.5), day("b", 30, 2, 1), day("a", 10, 3, 0.25) })
		expect(groups[1].name):toBe("b")
		expect(groups[2].name):toBe("a")
		expect(groups[2].tokens):toBe(20)
		expect(groups[2].count):toBe(4)
		expect(Report.money(groups[2])):toBe("$0.75")
	end)
end)

describe("/usage on H7", function()
	it("reads stored chats and H7's threads, and H7 refuses neither call", function()
		local h = H7Test.new()
		h:Stub("History", "Usage", {})
		h:Stub("Usage", "Days", {})
		h:Start()
		expect(#h:Calls()):toBe(0)
		expect(h:Command("usage", "7")):toBe(true)
		expect(h:Refused()):toEqual({})
		expect(#h:Calls("History")):toBe(1)
		expect(#h:Calls("Usage")):toBe(1)
		expect(h:Panel("usage")).never:toBeNil()
	end)

	it("leads with today, the last 7 days and the period, then models with their share", function()
		local h = H7Test.new()
		local today = os.date("!%Y-%m-%d", h:Now() // 1000) :: string
		h:Stub("History", "Usage", {
			row(today, "claude-sonnet-4-1", 1e6, 0),
			row("2000-01-01", "claude-sonnet-4-1", 3e6, 0),
		})
		h:Stub("Usage", "Days", {})
		h:Start()
		h:Command("usage", "30")
		h:Advance(0)
		local panel = h:Panel("usage")
		assert(panel, "no panel")
		local byId: { [string]: any } = {}
		for _, e in panel.Elements do
			byId[e.Id] = e
		end
		local summary = byId.summary
		assert(summary, "no summary")
		expect(summary.Rows[1].Cells[1]):toBe("Today")
		expect(summary.Rows[1].Cells[2]):toBe("1.0M")
		expect(summary.Rows[2].Cells[1]):toBe("Last 7 days")
		expect(summary.Rows[3].Cells[1]):toBe("Last 30 days")
		expect(summary.Rows[3].Cells[2]):toBe("4.0M")
		expect(byId["by-model"].Rows[1].Cells[3]):toBe("100%")
		expect(byId["by-day"].Rows[1].Cells[1]):toBe("today")
	end)

	it("opens the Usage panel in the window that ran it", function()
		local h = H7Test.new()
		h:Stub("History", "Usage", {})
		h:Stub("Usage", "Days", {})
		h:Start()
		expect(#h:Intents()):toBe(0)
		h:Command("usage")
		local open = h:Intents()[1]
		expect(open.Kind):toBe("open")
		expect(open.View.Kind):toBe("mount")
		expect(open.View.Plugin):toBe("usage")
		expect(open.View.Mount):toBe("panel.usage")
		expect(open.To):toBe("window")
	end)

	it("says what to do when a read fails, from the error's next step", function()
		local h = H7Test.new()
		h:Stub(
			"History",
			"Usage",
			H7Test.Error("h7/history_failed", "reading stored chats failed: denied", "check the CLI's data folder can be read")
		)
		h:Stub("Usage", "Days", {})
		h:Start()
		h:Command("usage", "7")
		h:Advance(0)
		local panel = h:Panel("usage")
		assert(panel, "no panel")
		local text: string? = nil
		for _, e in panel.Elements do
			if e.Id == "stored-error" then
				text = e.Text
			end
		end
		expect(text):toBe(
			"Your stored chats could not be read: reading stored chats failed: denied\ncheck the CLI's data folder can be read"
		)
	end)
end)
