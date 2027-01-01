--!strict
local Count = require("../src/count")

local MINUTE = 60000
local HOUR = 3600000
local DAY = 86400000

describe("Count", function()
	it("sums input and output tokens of every row", function()
		local rows = {
			{ InputTokens = 10, OutputTokens = 5, CacheReadTokens = 1000 },
			{ InputTokens = 1, OutputTokens = 0 },
		}
		expect(Count.total(rows)):toBe(16)
		expect(Count.total({})):toBe(0)
	end)

	it("sends the tokens since the mark, cut to the cap, and never below zero", function()
		expect(Count.plan(150, 100)):toEqual({ tokens = 50, mark = 150 })
		expect(Count.plan(100, 100)):toEqual({ tokens = 0, mark = 100 })
		expect(Count.plan(40, 100)):toEqual({ tokens = 0, mark = 40 })
		expect(Count.plan(Count.MAX_TOKENS * 3, 0)):toEqual({ tokens = Count.MAX_TOKENS, mark = Count.MAX_TOKENS * 3 })
	end)

	it("waits longer after each failure, up to a day", function()
		expect(Count.backoff(1)):toBe(5 * MINUTE)
		expect(Count.backoff(2)):toBe(10 * MINUTE)
		expect(Count.backoff(3)):toBe(20 * MINUTE)
		expect(Count.backoff(50)):toBe(DAY)
	end)

	it("writes only the four fields, with whole numbers", function()
		local id = string.rep("a", 32)
		expect(Count.body(id, 50, "0.6.0-pre.1")):toBe(
			'{"schema":1,"install_id":"' .. id .. '","tokens":50,"version":"0.6.0-pre.1"}'
		)
		expect(Count.body(id, 1, 'x"y')):toContain('"version":"xy"')
	end)

	it("makes a 32 hex digit id from the draws", function()
		local n = 0
		local id = Count.newId(function()
			n += 1
			return n
		end)
		expect(Count.isId(id)):toBe(true)
		expect(Count.isId("nope")):toBe(false)
		expect(Count.isId(nil)):toBe(false)
	end)
end)

-- What the fake services share: the plugin's stored keys, the tokens H7
-- has used and how the counter answers. One World can serve two H7Tests,
-- as one home serves H7 before and after a restart.
type World = { store: { [string]: string }, used: number, status: number }

local function world(): World
	return { store = {}, used = 0, status = 200 }
end

local function asText(v: any): string
	if typeof(v) == "buffer" then
		return buffer.tostring(v)
	end
	return tostring(v)
end

local function start(w: World, settings: { [string]: any }?): any
	local h = H7Test.new()
	-- The person lets the plugin reach the counter when H7 asks for net
	-- (a scope that needs consent). The plugin's own question, /telemetry
	-- yes or no, still decides whether anything is sent.
	h:Consent("net:request", true)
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
	h:Stub("Usage", "Days", function()
		return { { Day = "2026-01-01", Model = "m", InputTokens = w.used, OutputTokens = 0 } }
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

local function sends(h: any): { string }
	local out = {}
	for _, c in h:Calls("Net") do
		table.insert(out, asText(c.Args.Body))
	end
	return out
end

local function tokensOf(body: string): number
	return tonumber(string.match(body, '"tokens":(%d+)')) :: number
end

local function idOf(body: string): string
	return string.match(body, '"install_id":"(%x+)"') :: string
end

local function asks(h: any): number
	local n = 0
	for _, c in h:Calls("Storage") do
		if c.Method == "set" and c.Args.Key == "asked_ms" then
			n += 1
		end
	end
	return n
end

describe("telemetry on H7", function()
	it("says where sharing stands in one note, a newer one replacing it", function()
		local w = world()
		local h = start(w, { share_tokens = false })
		h:Command("telemetry")
		h:Command("telemetry")
		local notes = {}
		for _, intent in h:Intents() do
			if intent.Kind == "notify" then
				table.insert(notes, intent)
			end
		end
		expect(#notes):toBe(2)
		expect(notes[1].Note.Text):toBe("Token sharing is off. Nothing is sent.")
		expect(notes[1].Note.Group):toBe("telemetry")
		expect(notes[2].Note.Group):toBe("telemetry")
		expect(notes[2].To):toBe("window")
	end)

	it("sends nothing and asks nothing while share_tokens is off", function()
		local w = world()
		w.used = 500
		local h = start(w, { share_tokens = false })
		h:Advance(3 * HOUR)
		expect(#h:Calls("Net")):toBe(0)
		expect(h:Mount("ask")):toBeNil()
		expect(h:Refused()):toEqual({})
	end)

	it("asks once there are tokens, and sends nothing before a yes", function()
		local w = world()
		local h = start(w)
		h:Advance(MINUTE)
		expect(h:Mount("ask")):toBeNil()
		w.used = 100
		h:Advance(MINUTE)
		expect(h:Mount("ask")).never:toBeNil()
		w.used = 900
		h:Advance(5 * HOUR)
		expect(#h:Calls("Net")):toBe(0)
		expect(h:Refused()):toEqual({})
	end)

	it("asks again a day later when nobody answered", function()
		local w = world()
		w.used = 100
		local h = start(w)
		h:Advance(MINUTE)
		expect(asks(h)):toBe(1)
		h:Advance(DAY - 2 * MINUTE)
		expect(asks(h)):toBe(1)
		h:Advance(2 * MINUTE)
		expect(asks(h)):toBe(2)
		expect(#h:Calls("Net")):toBe(0)
	end)

	it("after a yes sends only the tokens that came after it, in the documented shape", function()
		local w = world()
		w.used = 100
		local h = start(w)
		h:Advance(MINUTE)
		expect(h:Command("telemetry", "yes")):toBe(true)
		expect(h:Mount("ask")):toBeNil()
		w.used = 150
		h:Advance(HOUR)
		local sent = sends(h)
		expect(#sent):toBe(1)
		local call = h:Calls("Net")[1]
		expect(call.Args.Method):toBe("POST")
		expect(call.Args.Url):toBe("https://h7.adam.lol/api/tokens")
		expect(sent[1]):toMatch('^{"schema":1,"install_id":"%x+","tokens":50,"version":"[^"]+"}$')
		expect(Count.isId(idOf(sent[1]))):toBe(true)
		-- Nothing new, nothing sent.
		h:Advance(2 * HOUR)
		expect(#sends(h)):toBe(1)
	end)

	it("after a no never sends and never asks again", function()
		local w = world()
		w.used = 100
		local h = start(w)
		h:Advance(MINUTE)
		h:Command("telemetry", "no")
		expect(h:Mount("ask")):toBeNil()
		w.used = 5000
		h:Advance(3 * DAY)
		expect(#h:Calls("Net")):toBe(0)
		expect(asks(h)):toBe(1)
		expect(w.store.consent):toBe("no")
	end)

	it("off forgets the id; on again asks again and a yes makes a new id", function()
		local w = world()
		w.used = 100
		local h = start(w)
		h:Advance(MINUTE)
		h:Command("telemetry", "yes")
		w.used = 150
		h:Advance(HOUR)
		local first = idOf(sends(h)[1])
		h:SetSetting("share_tokens", false)
		expect(w.store.install_id):toBeNil()
		expect(w.store.consent):toBeNil()
		w.used = 400
		h:Advance(2 * HOUR)
		expect(#sends(h)):toBe(1)
		h:SetSetting("share_tokens", true)
		h:Advance(MINUTE)
		expect(h:Mount("ask")).never:toBeNil()
		h:Command("telemetry", "yes")
		w.used = 410
		h:Advance(HOUR)
		local sent = sends(h)
		expect(#sent):toBe(2)
		expect(tokensOf(sent[2])):toBe(10)
		expect(idOf(sent[2])).never:toBe(first)
	end)

	it("does not count tokens twice across a restart", function()
		local w = world()
		w.used = 100
		local before = start(w)
		before:Advance(MINUTE)
		before:Command("telemetry", "yes")
		w.used = 150
		before:Advance(HOUR)
		expect(tokensOf(sends(before)[1])):toBe(50)

		local after = start(w)
		w.used = 170
		after:Advance(MINUTE)
		local sent = sends(after)
		expect(#sent):toBe(1)
		expect(tokensOf(sent[1])):toBe(20)
		expect(idOf(sent[1])):toBe(idOf(sends(before)[1]))
	end)

	it("backs off after a failure and sends the same tokens once it works", function()
		local w = world()
		w.used = 100
		local h = start(w)
		h:Advance(MINUTE)
		h:Command("telemetry", "yes")
		w.used = 150
		w.status = 503
		h:Advance(HOUR)
		expect(#sends(h)):toBe(1)
		-- The first wait is 5 minutes.
		h:Advance(4 * MINUTE)
		expect(#sends(h)):toBe(1)
		h:Advance(MINUTE)
		expect(#sends(h)):toBe(2)
		-- The second is 10.
		h:Advance(9 * MINUTE)
		expect(#sends(h)):toBe(2)
		w.status = 200
		h:Advance(MINUTE)
		local sent = sends(h)
		expect(#sent):toBe(3)
		expect(tokensOf(sent[3])):toBe(50)
		h:Advance(2 * HOUR)
		expect(#sends(h)):toBe(3)
	end)
end)
