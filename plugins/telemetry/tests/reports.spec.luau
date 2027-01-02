--!strict
local Reports = require("../src/reports")
local Sender = require("../src/sender")

local MINUTE = 60000
local HOUR = 3600000
local DAY = 86400000

local ID = string.rep("a", 32)

local function git(): any
	return {
		Name = "git",
		Version = "1.2.0",
		Author = { { Key = "git/push_failed", Count = 2 }, { Key = "h7/plugin_error", Count = 1 } },
		H7 = { { Key = "h7/actor_cold", Count = 1 } },
		Frames = { { At = "src/init.luau:12", Name = "push", Count = 2 } },
		Refusals = { { Key = "exec:run", Count = 1 } },
		HealthRuns = 24,
		HealthErrors = 1,
		Hooks = { { Point = "tool.check", Faults = 1, Timeouts = 0 } },
	}
end

local function batch(plugins: { any }?): any
	return { H7 = "0.6.0", Os = "linux", Plugins = plugins or { git() } }
end

describe("Reports", function()
	it("writes the collector's documented shape", function()
		expect(Reports.body(ID, batch())):toBe(
			'{"schema":1,"install_id":"'
				.. ID
				.. '","h7":"0.6.0","os":"linux","plugins":[{"name":"git","version":"1.2.0",'
				.. '"errors":{"author":{"git/push_failed":2,"h7/plugin_error":1},"h7":{"h7/actor_cold":1}},'
				.. '"frames":[{"at":"src/init.luau:12","fn":"push","count":2}],"refusals":{"exec:run":1},'
				.. '"health":{"runs":24,"errors":1},"hooks":{"tool.check":{"faults":1,"timeouts":0}}}]}'
		)
	end)

	it("drops every string that is not a code, a name or a plugin file line", function()
		local p = git()
		p.Author = {
			{ Key = "a message with spaces", Count = 1 },
			{ Key = '/home/me/"x"', Count = 1 },
			{ Key = "git/ok", Count = 1 },
		}
		p.Frames = {
			{ At = "/home/me/src/init.luau:3", Name = "x", Count = 1 },
			{ At = "../../etc/x.luau:1", Name = "x", Count = 1 },
			{ At = "src/a.luau:1", Name = "a name", Count = 1 },
			{ At = "src/b.luau:2", Name = "b", Count = 1 },
		}
		p.Refusals = { { Key = "thread/01J ABC", Count = 1 } }
		p.Hooks = { { Point = "C:\\x", Faults = 1, Timeouts = 0 } }
		local body = Reports.body(ID, batch({ p })) :: string
		expect(body):toContain('"author":{"git/ok":1}')
		expect(body):toContain('"frames":[{"at":"src/b.luau:2","fn":"b","count":1}]')
		expect(body):toContain('"refusals":{}')
		expect(body):toContain('"hooks":{}')
		expect(body).never:toContain("home")
		expect(body).never:toContain("thread")
		expect(body).never:toContain(" ")
	end)

	it("keeps counts whole, never negative and never past the cap", function()
		local p = git()
		p.Author = { { Key = "git/x", Count = -3 }, { Key = "git/y", Count = 2.7 }, { Key = "git/z", Count = 1e12 } }
		p.HealthRuns = 2
		p.HealthErrors = 5
		local body = Reports.body(ID, batch({ p })) :: string
		expect(body):toContain('"author":{"git/x":0,"git/y":2,"git/z":1000000}')
		expect(body):toContain('"health":{"runs":2,"errors":2}')
	end)

	it("sends nothing for an empty batch, a bad id or a plugin with a bad name", function()
		expect(Reports.body(ID, batch({}))):toBeNil()
		expect(Reports.body("nope", batch())):toBeNil()
		local p = git()
		p.Name = "Not A Name"
		expect(Reports.body(ID, batch({ p }))):toBeNil()
	end)

	it("stays under the collector's size cap", function()
		local many = {}
		for i = 1, 64 do
			local p = git()
			p.Name = "p" .. i
			p.Author = {}
			for j = 1, 64 do
				table.insert(p.Author, { Key = string.format("p%d/%s_%d", i, string.rep("c", 80), j), Count = 1 })
			end
			table.insert(many, p)
		end
		local body = Reports.body(ID, batch(many)) :: string
		expect(#body <= Reports.MAX_BYTES):toBe(true)
		expect(body):toContain('"name":"p1"')
	end)
end)

-- A fake H7 for the sender: its store, the batch it gives, how the
-- collector answers, and a clock that ticks once a minute as the
-- plugin's timer does.
type Fake = {
	now: number,
	store: { [string]: string },
	batch: any,
	-- The code Plugins:Reports fails with, when set.
	refuse: string?,
	status: number,
	reads: number,
	posts: { string },
}

local T0 = 1767225600000

local function fake(): Fake
	return { now = T0, store = {}, batch = batch(), status = 200, reads = 0, posts = {} }
end

local function sender(f: Fake): any
	local n = 0
	return Sender.new({
		now = function(): number
			return f.now
		end,
		read = function(key: string): string?
			return f.store[key]
		end,
		write = function(key: string, value: string)
			f.store[key] = value
		end,
		forget = function(key: string)
			f.store[key] = nil
		end,
		newId = function(): string
			n += 1
			return string.format("%032x", n)
		end,
		fetch = function(): (any, string?)
			f.reads += 1
			if f.refuse then
				return nil, f.refuse
			end
			return f.batch, nil
		end,
		post = function(body: string): number?
			table.insert(f.posts, body)
			return f.status
		end,
	})
end

-- Moves the clock on by `ms`, ticking once a minute on the way.
local function advance(f: Fake, s: any, ms: number)
	local target = f.now + ms
	while f.now + MINUTE <= target do
		f.now += MINUTE
		Sender.tick(s)
	end
	f.now = target
end

local function idOf(body: string): string
	return string.match(body, '"install_id":"(%x+)"') :: string
end

describe("Sender", function()
	it("waits a day, then sends a day's batch with its own id, then once a day", function()
		local f = fake()
		local s = sender(f)
		advance(f, s, MINUTE)
		expect(f.reads):toBe(0)
		expect(f.store.reports_due_ms):toBe(string.format("%d", T0 + MINUTE + DAY))
		advance(f, s, DAY - MINUTE)
		expect(f.reads):toBe(0)
		advance(f, s, MINUTE)
		expect(#f.posts):toBe(1)
		expect(f.posts[1]):toBe(Reports.body(idOf(f.posts[1]), f.batch))
		expect(idOf(f.posts[1])):toBe(f.store.reports_id)
		advance(f, s, DAY - MINUTE)
		expect(#f.posts):toBe(1)
		advance(f, s, MINUTE)
		expect(#f.posts):toBe(2)
	end)

	it("reads again a day after an empty batch", function()
		local f = fake()
		f.batch = batch({})
		local s = sender(f)
		advance(f, s, DAY + MINUTE)
		expect(f.reads):toBe(1)
		expect(#f.posts):toBe(0)
		f.batch = batch()
		advance(f, s, DAY - MINUTE)
		expect(f.reads):toBe(1)
		advance(f, s, MINUTE)
		expect(f.reads):toBe(2)
		expect(#f.posts):toBe(1)
	end)

	it("keeps the due time over a restart", function()
		local f = fake()
		advance(f, sender(f), MINUTE + 20 * HOUR)
		expect(#f.posts):toBe(0)
		local s = sender(f)
		advance(f, s, 4 * HOUR - MINUTE)
		expect(#f.posts):toBe(0)
		advance(f, s, MINUTE)
		expect(#f.posts):toBe(1)
	end)

	it("sends the same batch again after a failure, and drops it when refused for good", function()
		local f = fake()
		f.status = 503
		local s = sender(f)
		advance(f, s, DAY + MINUTE)
		expect(#f.posts):toBe(1)
		advance(f, s, 5 * MINUTE)
		expect(#f.posts):toBe(2)
		expect(f.posts[2]):toBe(f.posts[1])
		-- Read once: the unsent batch waits, it is not read again.
		expect(f.reads):toBe(1)
		f.status = 429
		advance(f, s, 10 * MINUTE)
		expect(#f.posts):toBe(3)
		advance(f, s, 30 * MINUTE)
		expect(#f.posts):toBe(3)
		expect(f.store.reports_body):toBeNil()
	end)

	it("sends an unsent batch after a restart without reading another", function()
		local f = fake()
		f.status = 503
		advance(f, sender(f), DAY + MINUTE)
		local first = f.posts[1]
		expect(f.store.reports_body):toBe(first)
		f.status = 200
		advance(f, sender(f), MINUTE)
		expect(#f.posts):toBe(2)
		expect(f.posts[2]):toBe(first)
		expect(f.reads):toBe(1)
		expect(f.store.reports_body):toBeNil()
	end)

	it("stops after a no until it is reset", function()
		local f = fake()
		f.refuse = "h7/consent_needed"
		local s = sender(f)
		advance(f, s, DAY + MINUTE)
		expect(f.reads):toBe(1)
		advance(f, s, 2 * DAY)
		expect(f.reads):toBe(1)
		f.refuse = nil
		Sender.reset(s)
		advance(f, s, DAY + MINUTE)
		expect(#f.posts):toBe(1)
	end)

	it("tries again later when the read fails for another reason", function()
		local f = fake()
		f.refuse = "h7/unavailable"
		local s = sender(f)
		advance(f, s, DAY + MINUTE)
		expect(f.reads):toBe(1)
		f.refuse = nil
		advance(f, s, 5 * MINUTE)
		expect(f.reads):toBe(2)
		expect(#f.posts):toBe(1)
	end)

	it("reset forgets the id, the due time and anything unsent; the next id is new", function()
		local f = fake()
		f.status = 503
		local s = sender(f)
		advance(f, s, DAY + MINUTE)
		local first = idOf(f.posts[1])
		Sender.reset(s)
		expect(f.store.reports_id):toBeNil()
		expect(f.store.reports_due_ms):toBeNil()
		expect(f.store.reports_body):toBeNil()
		f.status = 200
		advance(f, s, DAY + MINUTE)
		expect(#f.posts):toBe(2)
		expect(idOf(f.posts[2])).never:toBe(first)
	end)
end)

-- On H7: svc/plugins is the real one, and it counts only registry
-- plugins, so the batch here is always empty.
type World = { store: { [string]: string } }

local function asText(v: any): string
	if typeof(v) == "buffer" then
		return buffer.tostring(v)
	end
	return tostring(v)
end

local function start(w: World, consent: boolean?, settings: { [string]: any }?): any
	local h = H7Test.new()
	h:Consent("net:request", true)
	-- H7 asks the person the first time the plugin reads the report.
	h:Consent("plugins:reports", if consent == nil then true else consent)
	h:Stub("Storage", "Get", function(args)
		local v = w.store[args.Key]
		return if v == nil then nil else buffer.fromstring(v)
	end)
	h:Stub("Storage", "Set", function(args)
		local v = asText(args.Value)
		w.store[args.Key] = v
		return #v
	end)
	h:Stub("Storage", "Remove", function(args)
		local had = w.store[args.Key] ~= nil
		w.store[args.Key] = nil
		return had
	end)
	-- No tokens, so the token question never goes up.
	h:Stub("Usage", "Days", function()
		return {}
	end)
	h:Stub("Net", "Request", function(args)
		return { Status = 200, Headers = {}, Body = "", Truncated = false, Url = args.Url }
	end)
	for k, v in settings or {} do
		h:SetSetting(k, v)
	end
	h:Start()
	return h
end

local function posts(h: any): number
	local n = 0
	for _, c in h:Calls("Net") do
		if c.Args.Url == "https://h7.adam.lol/api/plugin-reports" then
			n += 1
		end
	end
	return n
end

describe("plugin reports on H7", function()
	it("reads and sends nothing while plugin_reports is off", function()
		local w = { store = {} }
		local h = start(w)
		h:Advance(2 * DAY)
		expect(posts(h)):toBe(0)
		expect(w.store.reports_id):toBeNil()
		expect(w.store.reports_due_ms):toBeNil()
		expect(h:Refused()):toEqual({})
	end)

	it("once on, reads a day later and sends nothing for an empty batch", function()
		local w = { store = {} }
		local h = start(w, true, { plugin_reports = true })
		h:Advance(DAY + 2 * MINUTE)
		expect(posts(h)):toBe(0)
		expect(w.store.reports_id):toMatch("^%x+$")
		-- Read: the next batch is due a day on.
		expect(tonumber(w.store.reports_due_ms) :: number > h:Now()):toBe(true)
		expect(h:Refused()):toEqual({})
	end)

	it("stops after a no until the setting is turned off and on", function()
		local w = { store = {} }
		local h = start(w, false)
		h:ExpectRefusal("h7/consent_needed", function()
			h:SetSetting("plugin_reports", true)
			h:Advance(DAY + 2 * MINUTE)
		end)
		h:Advance(2 * DAY)
		expect(posts(h)):toBe(0)
	end)

	it("off forgets the id and the due time", function()
		local w = { store = {} }
		local h = start(w, true, { plugin_reports = true })
		h:Advance(2 * MINUTE)
		expect(w.store.reports_id):toMatch("^%x+$")
		h:SetSetting("plugin_reports", false)
		expect(w.store.reports_id):toBeNil()
		expect(w.store.reports_due_ms):toBeNil()
	end)
end)
