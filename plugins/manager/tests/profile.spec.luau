--!strict
-- The Profile and Logs tabs' text (pure): sorting, numbers, the startup
-- line, slowest handlers and the log filter.
local Profile = require("../src/profile")
local Logs = require("../src/logs")

local function cost(over: { [string]: any }): PluginCost
	local c: { [string]: any } = {
		Calls = 0,
		TotalMs = 0,
		RecomputesPerSec = 0,
		MemoryBytes = 0,
		MemoryLimit = 67108864,
		Entries = {},
		Errors = 0,
		Overruns = 0,
	}
	for k, v in over do
		c[k] = v
	end
	return (c :: any) :: PluginCost
end

local COSTS: { [string]: PluginCost } = {
	agents = cost({
		LoadMs = 4.1,
		Trigger = "start (eager)",
		Calls = 1204,
		P95Ms = 2.1,
		TotalMs = 900,
		MemoryBytes = 2411724,
		RecomputesPerSec = 4,
		Entries = {
			{ Kind = "event", Name = "Sessions.Opened", Count = 1000, MaxMs = 11, TotalMs = 700 },
			{ Kind = "render", Name = "threads", Count = 204, MaxMs = 6, TotalMs = 200 },
		},
	}),
	status = cost({
		LoadMs = 1.8,
		Trigger = "start (eager)",
		Calls = 860,
		P95Ms = 0.4,
		TotalMs = 300,
		MemoryBytes = 524288,
		RecomputesPerSec = 9,
		Entries = { { Kind = "render", Name = "line", Count = 860, MaxMs = 3, TotalMs = 300 } },
	}),
	usage = cost({
		LoadMs = 6,
		Trigger = "command:/usage",
		Calls = 3,
		P95Ms = 9.8,
		TotalMs = 60,
		MemoryBytes = 1153433,
		Entries = { { Kind = "command", Name = "usage", Count = 3, MaxMs = 41, TotalMs = 60 } },
	}),
	worktrees = cost({}),
}

local function names(rows: { Profile.Row }): { string }
	local out = {}
	for _, r in rows do
		table.insert(out, r.Name)
	end
	return out
end

describe("Profile", function()
	it("sorts by load, total, p95 or heap, highest first, not loaded last", function()
		expect(names(Profile.rows(COSTS, "load"))):toEqual({ "usage", "agents", "status", "worktrees" })
		expect(names(Profile.rows(COSTS, "total"))):toEqual({ "agents", "status", "usage", "worktrees" })
		expect(names(Profile.rows(COSTS, "p95"))):toEqual({ "usage", "agents", "status", "worktrees" })
		expect(names(Profile.rows(COSTS, "heap"))):toEqual({ "agents", "usage", "status", "worktrees" })
	end)

	it("cycles the sorts", function()
		expect(Profile.nextSort("load")):toBe("total")
		expect(Profile.nextSort("total")):toBe("p95")
		expect(Profile.nextSort("p95")):toBe("heap")
		expect(Profile.nextSort("heap")):toBe("load")
	end)

	it("writes a row's cells", function()
		local rows = Profile.rows(COSTS, "total")
		local agents = rows[1]
		expect(agents.Load):toBe("4.1 ms")
		expect(agents.Trigger):toBe("start (eager)")
		expect(agents.Calls):toBe("1 204")
		expect(agents.P95):toBe("2.1 ms")
		expect(agents.Max):toBe("11 ms")
		expect(agents.Heap):toBe("2.3 MiB")
		expect(agents.Recomputes):toBe("4")
		local idle = rows[4]
		expect(idle.Load):toBe("—")
		expect(idle.Trigger):toBe("not loaded")
		expect(idle.P95):toBe("—")
		expect(idle.Max):toBe("—")
	end)

	it("groups thousands and keeps small rates to one decimal", function()
		expect(Profile.count(7)):toBe("7")
		expect(Profile.count(1204)):toBe("1 204")
		expect(Profile.count(1234567)):toBe("1 234 567")
		expect(Profile.rate(0.26)):toBe("0.3")
		expect(Profile.rate(12.4)):toBe("12")
		expect(Profile.rate(0)):toBe("0")
		expect(Profile.rate(9.96)):toBe("10")
		expect(Profile.rate(9.94)):toBe("9.9")
		expect(Profile.rate(2.0)):toBe("2")
	end)

	it("adds up the eager plugins' load for the startup line", function()
		expect(Profile.startup(COSTS)):toBe("startup: 5.9 ms (eager 2)")
		expect(Profile.startup({ worktrees = cost({}) })):toBe(nil)
	end)

	it("lists a plugin's slowest handlers by total time", function()
		local list = Profile.handlers(COSTS.agents)
		expect(#list):toBe(2)
		expect(list[1].Name):toBe("Sessions.Opened")
		expect(list[2].Name):toBe("threads")
	end)
end)

-- What H7 0.5.0's Plugins:Costs gives: no Trigger, Calls, P95Ms,
-- TotalMs or RecomputesPerSec, and entries without TotalMs. The Profile
-- shows those as unknown rather than failing.
local COSTS_050: { [string]: PluginCost } = {
	agents = ({
		LoadMs = 4.1,
		MemoryBytes = 2411724,
		MemoryLimit = 67108864,
		Entries = {
			{ Kind = "event", Name = "Sessions.Opened", Count = 1000, P95Ms = 1, MaxMs = 11 },
			{ Kind = "render", Name = "threads", Count = 204, MaxMs = 6 },
		},
		Errors = 0,
		Overruns = 0,
	} :: any) :: PluginCost,
	worktrees = (
			{ MemoryBytes = 0, MemoryLimit = 67108864, Entries = {}, Errors = 0, Overruns = 0 } :: any
		) :: PluginCost,
}

describe("Profile on H7 0.5.0", function()
	it("writes the numbers 0.5.0 does not give as unknown", function()
		for _, sort in Profile.SORTS do
			expect(names(Profile.rows(COSTS_050, sort))):toEqual({ "agents", "worktrees" })
		end
		local agents = Profile.rows(COSTS_050, "load")[1]
		expect(agents.Load):toBe("4.1 ms")
		expect(agents.Trigger):toBe("—")
		expect(agents.Calls):toBe("—")
		expect(agents.P95):toBe("—")
		expect(agents.Max):toBe("11 ms")
		expect(agents.Heap):toBe("2.3 MiB")
		expect(agents.Recomputes):toBe("—")
		local idle = Profile.rows(COSTS_050, "load")[2]
		expect(idle.Trigger):toBe("not loaded")
		expect(Profile.startup(COSTS_050)):toBe(nil)
	end)

	it("lists the handlers without their total time, by name", function()
		local list = Profile.handlers(COSTS_050.agents)
		expect(#list):toBe(2)
		expect(list[1].Name):toBe("Sessions.Opened")
		expect(list[2].Name):toBe("threads")
	end)
end)

describe("Logs", function()
	local LINES: { LogEntry } = {
		{ AtMs = 3, Seq = 3, Level = "error", Plugin = "my-weather", Text = "the host is down" },
		{ AtMs = 2, Seq = 2, Level = "info", Plugin = "agents", Text = "3 threads" },
		{ AtMs = 1, Seq = 1, Level = "warn", Plugin = "git", Text = "slow status for agents" },
	}

	it("filters by plugin name or text, in any case", function()
		expect(#Logs.filter(LINES, "")):toBe(3)
		local weather = Logs.filter(LINES, "WEATHER")
		expect(#weather):toBe(1)
		expect(weather[1].Plugin):toBe("my-weather")
		expect(#Logs.filter(LINES, "agents")):toBe(2)
		expect(#Logs.filter(LINES, "%d")):toBe(0)
	end)
end)
