--!strict
-- When plugin reports are read and sent (plugin API v3 17.6). H7's
-- services come in as plain functions, so specs drive it on their own
-- clock with their own batches: in H7Test, svc/plugins is the real one
-- and a spec cannot hand it a batch.
--
-- A day after the setting is turned on, then once a day, the day's batch
-- is read and sent with the reports' own id. A batch that fails to send
-- is sent again, and is not read again. The id, the due time and an
-- unsent batch are kept in Storage, so a restart does not put a report
-- off.

local Count = require("./count")
local Reports = require("./reports")

local Sender = {}

--- Storage keys.
Sender.K_ID = "reports_id" -- the plugin reports' own id
Sender.K_DUE = "reports_due_ms" -- when the next batch is read
Sender.K_BODY = "reports_body" -- a batch read and not sent yet

--- The codes that mean the person or H7 said no to Plugins:Reports.
Sender.REFUSED = {
	["h7/consent_needed"] = true,
	["h7/tool_not_granted"] = true,
	["h7/denied"] = true,
}

--- What the sender needs from H7.
export type Io = {
	now: () -> number,
	read: (key: string) -> string?,
	write: (key: string, value: string) -> (),
	forget: (key: string) -> (),
	newId: () -> string,
	--- The day's batch, or nil and the error's code (nil when it has none).
	fetch: () -> (any, string?),
	--- Sends a body. The status, or nil when it did not reach the collector.
	post: (body: string) -> number?,
}

export type Sender = {
	io: Io,
	loaded: boolean,
	id: string?,
	due: number?,
	-- A batch read and not sent yet: it is sent again after a failure.
	body: string?,
	failures: number,
	nextAt: number,
	-- The person said no when H7 asked: nothing until the setting is
	-- turned off and on.
	refused: boolean,
	-- Raised by every reset: a send that started before it keeps nothing.
	epoch: number,
}

function Sender.new(io: Io): Sender
	return {
		io = io,
		loaded = false,
		id = nil,
		due = nil,
		body = nil,
		failures = 0,
		nextAt = 0,
		refused = false,
		epoch = 0,
	}
end

--- Forgets the id, the due time and anything unsent.
function Sender.reset(s: Sender)
	s.epoch += 1
	s.loaded = true
	s.id = nil
	s.due = nil
	s.body = nil
	s.failures = 0
	s.nextAt = 0
	s.refused = false
	s.io.forget(Sender.K_ID)
	s.io.forget(Sender.K_DUE)
	s.io.forget(Sender.K_BODY)
end

local function load(s: Sender)
	if s.loaded then
		return
	end
	local id = s.io.read(Sender.K_ID)
	s.id = if Count.isId(id) then id else nil
	s.due = tonumber(s.io.read(Sender.K_DUE) or "")
	s.body = s.io.read(Sender.K_BODY)
	s.loaded = true
end

--- The next batch is read at `at`.
local function setDue(s: Sender, at: number)
	s.due = at
	s.nextAt = at
	s.io.write(Sender.K_DUE, string.format("%d", at))
end

--- Waits longer after each failure in a row.
function Sender.failed(s: Sender)
	s.failures += 1
	s.nextAt = s.io.now() + Count.backoff(s.failures)
end

--- Reads the day's batch when it is due and sends it.
function Sender.tick(s: Sender)
	if s.refused then
		return
	end
	local now = s.io.now()
	if now < s.nextAt then
		return
	end
	load(s)
	local epoch = s.epoch
	if s.id == nil then
		local id = s.io.newId()
		s.id = id
		s.io.write(Sender.K_ID, id)
	end
	if s.due == nil then
		-- The first batch holds a whole day.
		setDue(s, now + Count.DAY_MS)
		return
	end
	if s.body == nil then
		local due = s.due :: number
		if now < due then
			s.nextAt = math.min(due, now + Count.DAY_MS)
			return
		end
		local batch, code = s.io.fetch()
		if epoch ~= s.epoch then
			return
		end
		if batch == nil then
			if code and Sender.REFUSED[code] then
				s.refused = true
			else
				Sender.failed(s)
			end
			return
		end
		local body = Reports.body(s.id :: string, batch)
		if body == nil then
			-- Nothing went wrong: the next batch is due in a day.
			setDue(s, now + Count.DAY_MS)
			return
		end
		s.body = body
		s.io.write(Sender.K_BODY, body)
	end
	local status = s.io.post(s.body :: string)
	if epoch ~= s.epoch then
		return
	end
	if status == nil then
		Sender.failed(s)
		return
	end
	if (status >= 200 and status < 300) or Reports.FINAL[status] == true then
		-- Sent, or refused for good (429: this id already sent today): the
		-- batch goes either way.
		s.body = nil
		s.io.forget(Sender.K_BODY)
		s.failures = 0
		setDue(s, now + Count.DAY_MS)
	else
		Sender.failed(s)
	end
end

return Sender
