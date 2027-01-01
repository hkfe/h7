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
