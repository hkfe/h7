--!strict
-- The Profile and Logs tabs, and dev plugins (spec 15.6 to 15.8): the
-- rest of P-MANAGER-01's tabs, and l from the tabs that list plugins (P-MANAGER-02).

local function info(name: string, over: { [string]: any }?): PluginInfo
	local p: { [string]: any } = {
		Name = name,
		Version = "0.5.0",
		Description = name .. " does things",
		Tier = "official",
		State = "loaded",
		Dev = false,
		Services = {},
		LoadMs = 1.2,
	}
	for k, v in over or {} do
		p[k] = v
	end
	return (p :: any) :: PluginInfo
end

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

local INSTALLED = {
	info("agents", { LoadMs = 4.1 }),
	info("status", { LoadMs = 1.8 }),
	info("usage", { LoadMs = 6 }),
	info("hello", { Version = "0.0.1", Tier = "unverified", Dev = true, LoadMs = 0.4 }),
}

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
			{ Kind = "render", Name = "threads", Count = 204, P95Ms = 5, MaxMs = 6, TotalMs = 200 },
			{ Kind = "event", Name = "Sessions.Opened", Count = 1000, P95Ms = 1, MaxMs = 11, TotalMs = 700 },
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
}

-- 12:01, 12:02 and 12:03, written out of order.
local LOG: { LogEntry } = {
	{ AtMs = 43260000, Seq = 1, Level = "info", Plugin = "agents", Text = "3 threads" },
	{ AtMs = 43380000, Seq = 3, Level = "error", Plugin = "usage", Text = "the price list is missing" },
	{ AtMs = 43320000, Seq = 2, Level = "warn", Plugin = "status", Text = "slow render" },
}

local function open(args: string): (H7TestHarness, FakeWindow)
	local h = H7Test.new()
	h.Plugins:Set(INSTALLED)
	h.Plugins:SetRegistry({})
	h.Plugins:SetCosts(COSTS)
	h.Plugins:SetLog(LOG)
	local win = h:Window({ Columns = 110 })
	h:Start()
	win:Command("/plugins " .. args)
	return h, win
end

local function lines(text: string): { string }
	return string.split(text, "\n")
end

local function at(text: string, part: string): number
	for i, line in lines(text) do
		if string.find(line, part, 1, true) then
			return i
		end
	end
	return 0
end

describe("Profile", function()
	it("shows each plugin's costs, slowest load first, under the startup time", function()
		local _, win = open("profile")
		local front = win:Front()
		expect(front):toContain("[Profile]")
		expect(front):toContain("startup: 5.9 ms (eager 2)  sorted by load")
		expect(front):toContain("plugin  load    trigger         calls  p95     max     heap     recomp/s")
		expect(front):toContain("▶ usage   6.0 ms  command:/usage  3      9.8 ms  41 ms   1.1 MiB  0")
		expect(front):toContain("agents  4.1 ms  start (eager)   1 204  2.1 ms  11 ms   2.3 MiB  4")
		expect(at(front, "agents ") < at(front, "status ")):toBe(true)
		expect(front):toContain(
			"enter slowest handlers  o sort (load/total/p95/heap)  l log  / filter  ? help  q close"
		)
	end)

	it("sorts by total, p95 and heap with o", function()
		local _, win = open("profile")
		win:Press("o")
		local front = win:Front()
		expect(front):toContain("sorted by total")
		expect(front):toContain("▶ agents")
		win:Press("o")
		expect(win:Front()):toContain("sorted by p95")
		expect(win:Front()):toContain("▶ usage")
		win:Press("o")
		expect(win:Front()):toContain("sorted by heap")
		expect(win:Front()):toContain("▶ agents")
		win:Press("o")
		expect(win:Front()):toContain("sorted by load")
	end)

	it("lists a plugin's slowest handlers on enter; backspace goes back", function()
		local _, win = open("profile agents")
		win:Press("enter")
		local front = win:Front()
		expect(front):toContain("agents: slowest handlers")
		expect(front):toContain("entry            kind    calls  p95     max     total")
		expect(front):toContain("▶ Sessions.Opened  event   1 000  1.0 ms  11 ms   700 ms")
		expect(front):toContain("threads          render  204    5.0 ms  6.0 ms  200 ms")
		expect(front):toContain("l log  backspace back  q close")
		win:Press("backspace")
		front = win:Front()
		expect(front).never:toContain("agents: slowest handlers")
		expect(front):toContain("sorted by load")
	end)

	it("filters by plugin name", function()
		local _, win = open("profile")
		win:Press("/")
		win:Type("stat")
		local front = win:Front()
		expect(front):toContain("status")
		expect(front).never:toContain("agents  4.1")
	end)

	it("follows the costs as they change", function()
		local h, win = open("profile")
		local more = table.clone(COSTS)
		more.hello = cost({ LoadMs = 40, Trigger = "start (eager)", Calls = 2, TotalMs = 41 })
		h.Plugins:SetCosts(more)
		local front = win:Front()
		expect(front):toContain("startup: 46 ms (eager 3)")
		expect(front):toContain("▶ hello")
	end)

	it("says when nothing has run", function()
		local h, win = open("profile")
		h.Plugins:SetCosts({})
		expect(win:Front()):toContain("No plugin has run yet.")
	end)

	-- H7 0.5.0's Plugins:Costs leaves out the profiler fields: the tab
	-- shows them as unknown, and the manager keeps working.
	it("works with H7 0.5.0's costs, which lack the profiler numbers", function()
		local h, win = open("installed")
		h.Plugins:SetCosts({
			agents = ({
				LoadMs = 4.1,
				MemoryBytes = 2411724,
				MemoryLimit = 67108864,
				Entries = { { Kind = "event", Name = "Sessions.Opened", Count = 1000, MaxMs = 11 } },
				Errors = 0,
				Overruns = 0,
			} :: any) :: PluginCost,
		})
		win:Press("4")
		local front = win:Front()
		expect(front):toContain("[Profile]")
		expect(front):toContain("sorted by load")
		expect(front):toContain("agents  4.1 ms  —")
		win:Press("o")
		expect(win:Front()):toContain("sorted by total")
		win:Press("enter")
		front = win:Front()
		expect(front):toContain("agents: slowest handlers")
		expect(front):toContain("Sessions.Opened")
		win:Press("backspace")
		win:Press("esc")
		expect(win:Front()):toBe("")
		win:Command("/plugins profile")
		expect(win:Front()):toContain("[Profile]")
		expect(#h.Problems):toBe(0)
	end)

	it("opens on a plugin's handlers with p on Installed", function()
		local _, win = open("installed usage")
		win:Press("p")
		local front = win:Front()
		expect(front):toContain("[Profile]")
		expect(front):toContain("usage: slowest handlers")
		expect(front):toContain("▶ usage  command  3      —    41 ms  60 ms")
	end)

	it("opens the plugin's page at its whole log with l", function()
		local _, win = open("profile")
		win:Press("l")
		local front = win:Front()
		expect(front):toContain("h7 plugins › usage 0.5.0")
		expect(front):toContain("Log  l for the last 5")
		expect(front):toContain("error: the price list is missing")
	end)

	it("opens the handlers' plugin at its log with l", function()
		local _, win = open("profile agents")
		win:Press("enter")
		win:Press("l")
		local front = win:Front()
		expect(front):toContain("h7 plugins › agents 0.5.0")
		expect(front):toContain("Log  l for the last 5")
		expect(front):toContain("12:01 3 threads")
	end)

	it("ends the filter on enter, leaves the handlers on backspace, and closes on esc", function()
		local _, win = open("profile")
		win:Press("/")
		win:Type("us")
		win:Press("enter")
		local front = win:Front()
		expect(front):toContain("/ us")
		expect(front):toContain("▶ usage")
		win:Press("enter")
		expect(win:Front()):toContain("usage: slowest handlers")
		-- / does nothing here, so the next backspace leaves the handlers.
		win:Press("/")
		win:Press("backspace")
		front = win:Front()
		expect(front).never:toContain("usage: slowest handlers")
		expect(front):toContain("sorted by load")
		win:Press("esc")
		expect(win:Front()):toBe("")
	end)
end)

describe("Logs", function()
	it("interleaves every plugin's lines, newest first", function()
		local _, win = open("logs")
		local front = win:Front()
		expect(front):toContain("[Logs]")
		expect(front):toContain("▶ 12:03  error  usage   the price list is missing")
		expect(front):toContain("12:02  warn   status  slow render")
		expect(front):toContain("12:01  info   agents  3 threads")
		expect(at(front, "12:03") < at(front, "12:02")):toBe(true)
		expect(at(front, "12:02") < at(front, "12:01")):toBe(true)
		expect(front):toContain("enter open  e errors  w warnings  i info  / filter  ? help  q close")
	end)

	it("shows one level with e, w or i; the same key again shows all", function()
		local h, win = open("logs")
		win:Press("e")
		local front = win:Front()
		expect(front):toContain("only errors  e again shows every level")
		expect(front):toContain("the price list is missing")
		expect(front).never:toContain("slow render")
		win:Press("w")
		front = win:Front()
		expect(front):toContain("only warnings")
		expect(front):toContain("slow render")
		expect(front).never:toContain("3 threads")
		win:Press("i")
		expect(win:Front()):toContain("3 threads")
		expect(win:Front()).never:toContain("slow render")
		win:Press("i")
		expect(win:Front()):toContain("slow render")
		expect(win:Front()):toContain("3 threads")
		-- i on Logs picks a level; it installs nothing.
		expect(h.Plugins.Calls):toEqual({})
	end)

	it("says when a level has no lines", function()
		local h, win = open("logs")
		h.Plugins:SetLog({ LOG[1] })
		win:Press("w")
		expect(win:Front()):toContain("No warnings.")
	end)

	it("filters by plugin, as /agents", function()
		local _, win = open("logs")
		win:Press("/")
		win:Type("agents")
		local front = win:Front()
		expect(front):toContain("3 threads")
		expect(front).never:toContain("slow render")
	end)

	it("follows new lines", function()
		local h, win = open("logs")
		local more = table.clone(LOG)
		table.insert(
			more,
			{ AtMs = 43440000, Seq = 4, Level = "info", Plugin = "hello", Text = "reloaded" } :: LogEntry
		)
		h.Plugins:SetLog(more)
		expect(win:Front()):toContain("▶ 12:04  info   hello   reloaded")
	end)

	it("opens the line's plugin at its log on enter", function()
		local _, win = open("logs status")
		win:Press("enter")
		local front = win:Front()
		expect(front):toContain("h7 plugins › status 0.5.0")
		expect(front):toContain("Log  l for the last 5")
		expect(front):toContain("warn: slow render")
	end)

	it("opens the line's plugin at its log with l", function()
		local _, win = open("logs agents")
		win:Press("l")
		local front = win:Front()
		expect(front):toContain("h7 plugins › agents 0.5.0")
		expect(front):toContain("Log  l for the last 5")
		expect(front):toContain("12:01 3 threads")
	end)

	it("says when there is nothing", function()
		local h, win = open("logs")
		h.Plugins:SetLog({})
		expect(win:Front()):toContain("No log lines yet.")
	end)
end)

describe("dev plugins", function()
	it("show as dev and unverified, with hot reload", function()
		local _, win = open("installed hello")
		expect(win:Front()):toContain("▶ ● hello  dev  unverified  loaded  0.4 ms  hello does things · hot reload")
	end)

	it("check again on the page when they reload, with file:line errors inline", function()
		local h, win = open("installed hello")
		win:Press("enter")
		expect(win:Front()):toContain("h7 plugins › hello dev  unverified")
		h.Plugins:SetHealth(
			"hello",
			{
				{ Level = "error", Text = "src/init.luau:12: unknown global 'Foo'", Code = "check" },
			} :: { HealthCheck }
		)
		local after = table.clone(INSTALLED)
		after[4] = info(
			"hello",
			{ Version = "0.0.1", Tier = "unverified", Dev = true, State = "failed", Why = "check failed" }
		)
		h.Plugins:Set(after)
		local front = win:Front()
		expect(front):toContain("✗ src/init.luau:12: unknown global 'Foo'")
		local healths = 0
		for _, call in h.Plugins.Calls do
			if call == "Health hello" then
				healths += 1
			end
		end
		expect(healths):toBe(2)
	end)

	it("show the newest check when two reloads' answers arrive out of order", function()
		local h, win = open("installed hello")
		win:Press("enter")
		h.Plugins:HoldHealth(true)
		h.Plugins:SetHealth(
			"hello",
			{ { Level = "error", Text = "src/init.luau:3: old error", Code = "check" } } :: { HealthCheck }
		)
		local first = table.clone(INSTALLED)
		first[4] = info("hello", { Version = "0.0.1", Tier = "unverified", Dev = true, LoadMs = 0.5 })
		h.Plugins:Set(first)
		h.Plugins:SetHealth("hello", { { Text = "all checks pass" } } :: { HealthCheck })
		local second = table.clone(INSTALLED)
		second[4] = info("hello", { Version = "0.0.1", Tier = "unverified", Dev = true, LoadMs = 0.6 })
		h.Plugins:Set(second)
		-- The newer answer lands first, the older one last.
		h.Plugins:HoldHealth(false)
		local front = win:Front()
		expect(front):toContain("✓ all checks pass")
		expect(front).never:toContain("old error")
	end)

	it("check again when a second save in a row fails", function()
		local h, win = open("installed hello")
		win:Press("enter")
		h.Plugins:SetHealth(
			"hello",
			{ { Level = "error", Text = "src/init.luau:12: first error", Code = "check" } } :: { HealthCheck }
		)
		local after = table.clone(INSTALLED)
		after[4] = info("hello", { Version = "0.0.1", Tier = "unverified", Dev = true, State = "failed" })
		h.Plugins:Set(after)
		expect(win:Front()):toContain("✗ src/init.luau:12: first error")
		-- The second failed load leaves the entry as it was but logs a line.
		h.Plugins:SetHealth(
			"hello",
			{ { Level = "error", Text = "src/init.luau:20: second error", Code = "check" } } :: { HealthCheck }
		)
		local more = table.clone(LOG)
		table.insert(
			more,
			{ AtMs = 43440000, Seq = 4, Level = "error", Plugin = "hello", Text = "load failed" } :: LogEntry
		)
		h.Plugins:SetLog(more)
		local front = win:Front()
		expect(front):toContain("✗ src/init.luau:20: second error")
		expect(front).never:toContain("first error")
	end)

	it("do not check again when another plugin changes", function()
		local h, win = open("installed hello")
		win:Press("enter")
		local after = table.clone(INSTALLED)
		after[1] = info("agents", { LoadMs = 5 })
		h.Plugins:Set(after)
		local _ = win:Front()
		local healths = 0
		for _, call in h.Plugins.Calls do
			if call == "Health hello" then
				healths += 1
			end
		end
		expect(healths):toBe(1)
	end)
end)
