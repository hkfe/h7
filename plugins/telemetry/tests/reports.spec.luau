--!strict
local Reports = require("../src/reports")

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

-- What the fake services share: the plugin's stored keys, the batch H7
-- gives and how the collector answers.
type World = { store: { [string]: string }, batch: any, status: number }

local function world(): World
	return { store = {}, batch = batch(), status = 200 }
end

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
	h:Stub("Plugins", "Reports", function()
		return w.batch
	end)
	h:Stub("Net", "Request", function(args)
		return { Status = w.status, Headers = {}, Body = "", Truncated = false, Url = args.Url }
	end)
	for k, v in settings or {} do
		h:SetSetting(k, v)
	end
	h:Start()
	return h
end

local function posts(h: any): { string }
	local out = {}
	for _, c in h:Calls("Net") do
		if c.Args.Url == "https://h7.adam.lol/api/plugin-reports" then
			table.insert(out, asText(c.Args.Body))
		end
	end
	return out
end

local function reads(h: any): number
	return #h:Calls("Plugins")
end

local function idOf(body: string): string
	return string.match(body, '"install_id":"(%x+)"') :: string
end

describe("plugin reports on H7", function()
	it("reads and sends nothing while plugin_reports is off", function()
		local w = world()
		local h = start(w)
		h:Advance(2 * DAY)
		expect(reads(h)):toBe(0)
		expect(#posts(h)):toBe(0)
		expect(w.store.reports_id):toBeNil()
		expect(w.store.reports_due_ms):toBeNil()
		expect(h:Refused()):toEqual({})
	end)

	it("once on, sends a day's batch with its own id a day later", function()
		local w = world()
		local h = start(w, true, { plugin_reports = true })
		h:Advance(MINUTE)
		expect(reads(h)):toBe(0)
		h:Advance(DAY - MINUTE)
		expect(reads(h)):toBe(0)
		h:Advance(MINUTE)
		local sent = posts(h)
		expect(#sent):toBe(1)
		local call = h:Calls("Net")[1]
		expect(call.Args.Method):toBe("POST")
		expect(sent[1]):toBe(Reports.body(idOf(sent[1]), w.batch))
		expect(idOf(sent[1])):toBe(w.store.reports_id)
		-- The token count's id is another, and none was made.
		expect(w.store.install_id):toBeNil()
		-- The next one is a day later.
		h:Advance(DAY - MINUTE)
		expect(#posts(h)):toBe(1)
		h:Advance(MINUTE)
		expect(#posts(h)):toBe(2)
	end)

	it("reads again a day after an empty batch", function()
		local w = world()
		w.batch = batch({})
		local h = start(w, true, { plugin_reports = true })
		h:Advance(DAY + MINUTE)
		expect(reads(h)):toBe(1)
		expect(#posts(h)):toBe(0)
		w.batch = batch()
		h:Advance(DAY - MINUTE)
		expect(reads(h)):toBe(1)
		h:Advance(MINUTE)
		expect(reads(h)):toBe(2)
		expect(#posts(h)):toBe(1)
	end)

	it("keeps the due time over a restart", function()
		local w = world()
		local h = start(w, true, { plugin_reports = true })
		h:Advance(MINUTE + 20 * HOUR)
		expect(#posts(h)):toBe(0)
		h:Reload()
		h:Advance(4 * HOUR + MINUTE)
		expect(#posts(h)):toBe(1)
	end)

	it("sends the same batch again after a failure, and drops it when refused for good", function()
		local w = world()
		w.status = 503
		local h = start(w, true, { plugin_reports = true })
		h:Advance(DAY + MINUTE)
		expect(#posts(h)):toBe(1)
		h:Advance(5 * MINUTE)
		local sent = posts(h)
		expect(#sent):toBe(2)
		expect(sent[2]):toBe(sent[1])
		-- Read once: the unsent batch waits, it is not read again.
		expect(reads(h)):toBe(1)
		w.status = 429
		h:Advance(10 * MINUTE)
		expect(#posts(h)):toBe(3)
		h:Advance(30 * MINUTE)
		expect(#posts(h)):toBe(3)
		expect(w.store.reports_body):toBeNil()
	end)

	it("sends an unsent batch after a restart without reading another", function()
		local w = world()
		w.status = 503
		local h = start(w, true, { plugin_reports = true })
		h:Advance(DAY + MINUTE)
		local first = posts(h)[1]
		expect(w.store.reports_body):toBe(first)
		h:Reload()
		w.status = 200
		h:Advance(MINUTE)
		local sent = posts(h)
		expect(#sent):toBe(2)
		expect(sent[2]):toBe(first)
		expect(reads(h)):toBe(1)
		expect(w.store.reports_body):toBeNil()
	end)

	it("stops after a no until the setting is turned off and on", function()
		local w = world()
		local h = start(w, false)
		h:ExpectRefusal("h7/consent_needed", function()
			h:SetSetting("plugin_reports", true)
			h:Advance(DAY + 2 * MINUTE)
		end)
		h:Advance(2 * DAY)
		expect(#posts(h)):toBe(0)
	end)

	it("off forgets the id; on again makes a new one", function()
		local w = world()
		local h = start(w, true, { plugin_reports = true })
		h:Advance(DAY + MINUTE)
		local first = idOf(posts(h)[1])
		h:SetSetting("plugin_reports", false)
		expect(w.store.reports_id):toBeNil()
		expect(w.store.reports_due_ms):toBeNil()
		h:Advance(2 * DAY)
		expect(#posts(h)):toBe(1)
		h:SetSetting("plugin_reports", true)
		h:Advance(DAY + MINUTE)
		local sent = posts(h)
		expect(#sent):toBe(2)
		expect(idOf(sent[2])).never:toBe(first)
	end)
end)
