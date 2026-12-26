--!nocheck
-- H7Test: a fake H7 for one plugin (spec §13.5, apis/_test/H7Test.d.luau).
--
-- A harness owns the fake world: sessions, chats, subagents, windows, the
-- clock, settings and store contents. Start loads src/init.luau with an
-- `h7` whose GetService gives a mock for each service the manifest declares
-- and refuses the rest. Restart drops that instance (h7.Root, its tasks,
-- connections, timers, rows, open surfaces and registrations) and loads the
-- plugin again on the same world.
--
-- Values are pulled, not pushed: a window renders when the test asks for
-- its text, so every read sees the current state without a reactive graph.
-- Handlers and tasks are coroutines on one scheduler; Fire, Advance and
-- Start run them until nothing is ready, then raise the first error.
--
-- The mocks are written by hand from the apis/ sketch until the registry
-- (M1.3) can generate them.

local native, manifest, render, globals = ...

local PLUGIN = manifest.name or "plugin"

local SERVICES = {
	"UI",
	"Input",
	"Theme",
	"Sessions",
	"Chat",
	"Settings",
	"Storage",
	"Net",
	"Exec",
	"Fs",
	"Secrets",
	"Notify",
	"Presence",
	"Clipboard",
	"Plugins",
	"Tasks",
	"Log",
	"Agents",
	"Approvals",
	"History",
	"Model",
	"Tools",
	"Prompt",
	"Workspace",
	"Git",
	"Backends",
	"Windows",
}
local KNOWN = {}
for _, name in SERVICES do
	KNOWN[string.lower(name)] = name
end

local SIGNALS = {
	Sessions = {
		"Opened",
		"Closed",
		"UserSent",
		"TurnStarted",
		"TurnEnded",
		"ToolCalled",
		"ToolFinished",
		"TextFinished",
		"ThinkingFinished",
		"Notice",
		"Ended",
	},
	Chat = { "Changed" },
	Settings = { "Changed" },
	Agents = { "SubagentStarted", "SubagentFinished", "BackgroundEnded" },
	Approvals = { "Requested", "Resolved" },
	Backends = { "Hook" },
	Tools = { "Called" },
	Windows = { "Opened", "Closed" },
}

-- Scopes that imply another: `service.scope` -> the implied scope.
local IMPLIES = {
	["approvals.narrow"] = "observe",
}

local declared = {}
for key in manifest.services or {} do
	declared[string.lower(key)] = true
end

-- Handle members that need a scope, as the real host checks them (the
-- @scope tags in apis/). A scope in SCOPE_IMPLIES (`service.scope`) grants
-- another too.
local SCOPED = {
	Chat = {
		Get = "read",
		Of = "read",
		Transcript = "read",
		Changed = "read",
		Rename = "write",
		Pin = "write",
		Fork = "write",
	},
}
local SCOPE_IMPLIES = {
	["chat.write"] = "read",
}

-- Whether plugin.toml gives service `key` scope `scope`.
local function hasScope(key: string, scope: string): boolean
	for name, decl in manifest.services or {} do
		if string.lower(name) == string.lower(key) and type(decl) == "table" then
			for _, s in decl.scopes or {} do
				if s == scope or SCOPE_IMPLIES[string.lower(key) .. "." .. s] == scope then
					return true
				end
			end
		end
	end
	return false
end

-- Service `key`'s handle behind its scope checks: a member that needs a
-- scope plugin.toml does not give throws h7/scope_denied, a method when it
-- is called, a signal when it is read.
-- The Secrets the mock made (data.rs Secret): what each holds, by the
-- userdata the plugin gets. Net takes only these, as H7 takes only its
-- own: a table with a Format function is not a Secret.
local SECRETS = setmetatable({}, { __mode = "k" })

local newSecret
function newSecret(info)
	local methods = {
		-- secrets.rs SecretHandle::format: another Secret, wrapped.
		Format = function(self, pattern)
			if SECRETS[self] == nil then
				error("h7/bad_argument: call Secret:Format with a colon", 2)
			end
			local before, after = nil, nil
			if type(pattern) == "string" then
				local _, n = string.gsub(pattern, "{}", "")
				if n == 1 then
					before, after = string.match(pattern, "^(.-){}(.*)$")
				end
			end
			if before == nil then
				error('h7/bad_argument: Secret:Format takes a pattern with one {} for the value, such as "Bearer {}"', 2)
			end
			return newSecret({
				owner = info.owner,
				key = info.key,
				hosts = info.hosts,
				before = before .. info.before,
				after = info.after .. after,
			})
		end,
	}
	local mt = {
		__index = function(_, key)
			local m = methods[key]
			if m == nil then
				error("h7/bad_argument: a Secret has only Format, not " .. tostring(key), 2)
			end
			return m
		end,
		__tostring = function()
			return "Secret(" .. info.key .. ")"
		end,
		__metatable = "Secret",
	}
	local secret
	if newproxy then
		secret = newproxy(true)
		local own = getmetatable(secret)
		for k, v in mt do
			own[k] = v
		end
	else
		secret = setmetatable({}, mt)
	end
	SECRETS[secret] = info
	return secret
end

local function guarded(key: string, service)
	local needs = SCOPED[key]
	if not needs then
		return service
	end
	local function denied(member: string): string?
		local scope = needs[member]
		if scope == nil or hasScope(key, scope) then
			return nil
		end
		return "h7/scope_denied: " .. PLUGIN .. " needs the " .. scope .. " scope of " .. key
			.. ": add it to [services] " .. string.lower(key) .. " in plugin.toml"
	end
	return setmetatable({}, {
		__index = function(_, member)
			local value = service[member]
			if type(value) == "function" then
				return function(...)
					local why = denied(member)
					if why then
						error(why, 2)
					end
					return value(...)
				end
			end
			local why = denied(member)
			if why then
				error(why, 2)
			end
			return value
		end,
	})
end

-- A chat name as H7 keeps it (h7_core::clean_name): one line, spaces
-- collapsed, at most 80 characters; nil when nothing is left.
local function cleanName(name: string): string?
	local line = string.gsub(string.gsub(string.gsub(name, "%c", " "), "%s+", " "), "^ ?(.-) ?$", "%1")
	if line == "" then
		return nil
	end
	local n = utf8.len(line)
	if n and n > 80 then
		line = string.sub(line, 1, (utf8.offset(line, 81) or #line + 1) - 1) .. "…"
	end
	return line
end

-- Signals a scope guards, as the host's need_scope does: reading one
-- without the scope in plugin.toml raises h7/scope_denied.
local SIGNAL_SCOPES = {
	Backends = { Hook = "hooks" },
}

-- The scope `service`'s signal `name` needs and the plugin did not
-- declare, if any.
local function deniedScope(service: string, name: string): string?
	local scope = (SIGNAL_SCOPES[service] or {})[name]
	if scope == nil then
		return nil
	end
	for key, decl in manifest.services or {} do
		if string.lower(key) == string.lower(service) and type(decl) == "table" then
			if table.find(decl.scopes or {}, scope) then
				return nil
			end
		end
	end
	return scope
end

local function copy(v)
	if type(v) ~= "table" then
		return v
	end
	local out = {}
	for k, x in v do
		out[copy(k)] = copy(x)
	end
	return out
end

-- Whether two JSON values say the same, as a Luau table and a TOML
-- manifest give them: 1 and 1.0 match, and so do {} and [] (an empty Luau
-- table is either). As the server's Tools:Register compares them.
local function sameJson(a, b): boolean
	if type(a) ~= "table" or type(b) ~= "table" then
		return a == b
	end
	for k, v in a do
		if not sameJson(v, b[k]) then
			return false
		end
	end
	for k in b do
		if a[k] == nil then
			return false
		end
	end
	return true
end

local function h7error(code: string, message: string, vars: any?)
	return { code = code, message = message, vars = vars }
end

------------------------------------------------------------------------
-- Values

-- A value is userdata, as H7's own is (h7-api rt/reactive.rs): a plugin
-- that takes one for a table fails here too.
local ReadValue = {}
ReadValue.__index = ReadValue
-- The mock's side of each value: _get, _set and Changed.
local VALUES = setmetatable({}, { __mode = "k" })

local function newValue(fields)
	local value = newproxy(true)
	local mt = getmetatable(value)
	setmetatable(fields, ReadValue)
	mt.__index = fields
	mt.__newindex = fields
	mt.__type = "ReadValue"
	VALUES[value] = true
	return value
end

function ReadValue:Get()
	return self._get()
end

function ReadValue:Set(value)
	if not self._set then
		error("this value is read-only", 2)
	end
	self._set(value)
end

local function isValue(x): boolean
	return type(x) == "userdata" and VALUES[x] == true
end

local function use(x)
	while isValue(x) do
		x = x:Get()
	end
	return x
end

-- Deep equality for plain values and tables.
local function same(a, b): boolean
	if a == b then
		return true
	end
	if type(a) ~= "table" or type(b) ~= "table" then
		return false
	end
	for k, v in a do
		if not same(v, b[k]) then
			return false
		end
	end
	for k in b do
		if a[k] == nil then
			return false
		end
	end
	return true
end

------------------------------------------------------------------------
-- The scheduler: tasks are coroutines; timers run on the fake clock.

-- The Tasks limits, as H7 has them (server/h7-server/src/services/tasks.rs).
local MIN_EVERY_MS = 250
local MAX_DELAY_MS = 86400000
local MAX_TIMERS = 64
local MAX_SLEEPS = 256
local MAX_TASKS = 32
local MAX_PARKED = 256
local WALL_MS = 60000

local function weak()
	return setmetatable({}, { __mode = "k" })
end

local function newScheduler()
	-- Each task belongs to the plugin instance that started it (`owner`),
	-- so Restart can stop an old instance's tasks. `current` is the owner of
	-- the running task; `active` is the started instance, the owner of work
	-- the test starts from outside a task (a key press, a command).
	local s = {
		ready = {},
		timers = {},
		now = 0,
		seq = 0,
		errors = {},
		failures = {},
		owners = setmetatable({}, { __mode = "k" }),
		-- Every task the scheduler made (only these may Await or Wait),
		-- when each started on the fake clock, the ones waiting (in Await:
		-- the future; in Wait: true), the ones ended for good, and each
		-- Spawn's record.
		tasks = weak(),
		started = weak(),
		waiting = weak(),
		dead = weak(),
		spawns = weak(),
		-- A key's or command's Run: H7 calls it, not as a task, so it
		-- cannot wait (views.rs call).
		sync = weak(),
		current = nil,
		active = nil,
		-- Derived values an Observer watches: { value, last, owner }. A
		-- derived value has no dependency graph here, so settle reads each
		-- again and fires its Changed when the result differs, as H7's
		-- reactive graph would.
		observed = {},
	}

	function s.spawnAs(owner, fn, ...)
		local co = coroutine.create(fn)
		s.owners[co] = owner
		s.tasks[co] = true
		s.started[co] = s.now
		table.insert(s.ready, { co = co, args = table.pack(...) })
		return co
	end

	--- End task co for good: it never runs again, and a Spawn frees its
	--- place.
	function s.kill(co)
		s.dead[co] = true
		s.waiting[co] = nil
		local spawn = s.spawns[co]
		if spawn then
			spawn.ended()
		end
	end

	--- End task co with an error, as H7 drops it: its Spawn's future fails
	--- (and fails the case unless something observes it); any other task's
	--- error fails the case.
	function s.fail(co, code: string, message: string)
		local spawn = s.spawns[co]
		s.kill(co)
		if spawn then
			if spawn.future._state == "pending" then
				spawn.future:_settle(nil, h7error(code, message))
				table.insert(s.failures, spawn.future)
			end
		else
			table.insert(s.errors, code .. ": " .. message)
		end
	end

	--- Whether the running coroutine is a task the scheduler made, and so
	--- may yield; raise h7/not_async otherwise (a file loading, or a
	--- coroutine of the plugin's own), as H7 does.
	function s.mayWait(what: string)
		local co = coroutine.running()
		if not (co and s.tasks[co] and not s.sync[co] and coroutine.isyieldable()) then
			error(
				"h7/not_async: "
					.. what
					.. " works only in a task H7 runs (a handler, a timer, Spawn or Then), not while a file loads, in a key's or command's Run or in a coroutine of your own; use Then",
				3
			)
		end
		return co
	end

	--- When task co, waiting in Await, reaches its wall cap: nil for one
	--- in Wait, or of a restarted instance (H7 dropped its VM).
	local function wallOf(co, f)
		local owner = s.owners[co]
		if f == true or not s.started[co] or (owner and owner.live == false) then
			return nil
		end
		return s.started[co] + WALL_MS
	end

	--- Drop the tasks waiting in Await past their wall cap at the fake
	--- clock's now.
	function s.walls()
		local late = {}
		for co, f in s.waiting do
			local at = wallOf(co, f)
			if at and at <= s.now then
				table.insert(late, co)
			end
		end
		for _, co in late do
			s.fail(co, "h7/deadline_exceeded", "a task waited past its 60 s wall cap; for longer waits use Tasks:Every or Tasks:Delay")
		end
	end

	--- When the next task waiting in Await reaches its wall cap.
	function s.nextWall()
		local best
		for co, f in s.waiting do
			local at = wallOf(co, f)
			if at and (not best or at < best) then
				best = at
			end
		end
		return best
	end

	function s.spawn(fn, ...)
		return s.spawnAs(s.current or s.active, fn, ...)
	end

	function s.resume(co, ...)
		table.insert(s.ready, { co = co, args = table.pack(...) })
	end

	function s.drain()
		local steps = 0
		while #s.ready > 0 do
			steps += 1
			if steps > 100000 then
				s.ready = {}
				table.insert(s.errors, "tasks did not settle after 100000 steps")
				return
			end
			local item = table.remove(s.ready, 1)
			local owner = s.owners[item.co]
			-- A restarted instance's tasks, and tasks ended for good (a
			-- cancelled Spawn, one past its wall cap), never run again.
			if coroutine.status(item.co) == "suspended" and not (owner and owner.live == false) and not s.dead[item.co] then
				local outer = s.current
				s.current = owner
				s.waiting[item.co] = nil
				local ok, err = coroutine.resume(item.co, table.unpack(item.args, 1, item.args.n))
				s.current = outer
				-- A task may only wait through Await (or Wait): any other
				-- yield ends it, as in H7.
				if ok and coroutine.status(item.co) == "suspended" and not s.waiting[item.co] and not s.dead[item.co] then
					s.fail(item.co, "h7/not_async", "a task may only wait through Future:Await, not coroutine.yield")
				end
				-- A key's or command's Run reads the clipboard only until
				-- it first yields (Clipboard.d.luau).
				if s.invoked and s.invoked.co == item.co then
					s.invoked = nil
				end
				if not ok then
					table.insert(s.errors, if type(err) == "table" then tostring(err.code) .. ": " .. tostring(err.message) else tostring(err))
				end
			end
		end
	end

	--- Read every observed derived value again; fire Changed on those whose
	--- result differs. True when one did.
	function s.recheck(): boolean
		local fired = false
		local kept = {}
		for _, entry in s.observed do
			if entry.live and not (entry.owner and entry.owner.live == false) then
				table.insert(kept, entry)
				local ok, now = pcall(entry.value._get)
				if ok and not same(entry.last, now) then
					entry.last = now
					entry.value.Changed:_fire(now)
					fired = true
				end
			end
		end
		s.observed = kept
		return fired
	end

	--- Drain, then raise the first error a task hit. A failed Spawn waits for
	--- finish: the test may still await it later, in a timer.
	function s.settle()
		s.drain()
		local rounds = 0
		while s.recheck() do
			rounds += 1
			if rounds > 1000 then
				table.insert(s.errors, "observed values did not settle after 1000 rounds")
				break
			end
			s.drain()
		end
		if #s.errors > 0 then
			local first = s.errors[1]
			s.errors = {}
			error(first, 0)
		end
	end

	--- At the end of a case: raise the first failed Spawn that nothing
	--- awaited or took with Then.
	function s.finish()
		local failures = s.failures
		s.failures = {}
		for _, f in failures do
			if not f._observed then
				error(tostring(f._err.code) .. ": " .. tostring(f._err.message), 0)
			end
		end
	end

	function s.timer(ms: number, fn, every: boolean, owner)
		s.seq += 1
		local t = { due = s.now + ms, ms = ms, every = every, fn = fn, owner = owner, seq = s.seq, live = true }
		table.insert(s.timers, t)
		return t
	end

	function s.advance(ms: number)
		assert(type(ms) == "number" and ms >= 0, "Advance needs a number of milliseconds")
		local target = s.now + ms
		local fired = 0
		while true do
			local best
			local live = {}
			for _, t in s.timers do
				if t.live then
					table.insert(live, t)
					if t.due <= target and (not best or t.due < best.due or (t.due == best.due and t.seq < best.seq)) then
						best = t
					end
				end
			end
			s.timers = live
			-- A wall cap due first (or with the timer) drops its tasks
			-- before the timer fires, as H7's pump does.
			local wall = s.nextWall()
			if wall and wall <= target and (not best or wall <= best.due) then
				s.now = math.max(s.now, wall)
				s.walls()
				s.drain()
				continue
			end
			if not best then
				break
			end
			fired += 1
			if fired > 100000 then
				error("Advance fired 100000 timers and is not done: does a timer re-arm itself at 0 ms?", 3)
			end
			s.now = best.due
			if best.every then
				s.seq += 1
				best.due += best.ms
				best.seq = s.seq
			else
				best.live = false
			end
			s.spawnAs(best.owner, best.fn)
			s.drain()
		end
		s.now = target
		s.settle()
	end

	function s.drop(owner)
		for _, t in s.timers do
			if t.owner == owner then
				t.live = false
			end
		end
	end

	return s
end

------------------------------------------------------------------------
-- Futures, signals, scopes

local Future = {}
Future.__index = Future

local function newFuture(sched)
	return setmetatable({ _state = "pending", _waiters = {}, _thens = {}, _sched = sched }, Future)
end

-- A service's answer. The mock has it at once, but H7 answers later (on
-- its next pump), so `_later` marks it: Await in a Run, which H7 calls
-- rather than running as a task, raises h7/not_async on it, as in H7.
local function done(sched, value)
	local f = newFuture(sched)
	f._state, f._value, f._later = "done", value, true
	return f
end

local function failed(sched, code: string, message: string)
	local f = newFuture(sched)
	f._state, f._err, f._later = "failed", h7error(code, message), true
	return f
end

-- A Future H7 gives already settled (Clipboard:Read outside the Run that
-- may read): Await returns at once anywhere.
local function settledNow(sched, value)
	local f = newFuture(sched)
	f._state, f._value = "done", value
	return f
end

local function isNull(v: any): boolean
	return type(v) == "table" and tostring(v) == "null"
end

-- Does v pass the rules of a SettingField or SettingItem f, as the host's
-- validate_value checks them (a float takes a whole number too)? Patterns
-- are not checked here.
local function fitsRules(f: any, v: any): boolean
	local kind = f.Type
	if kind == "bool" then
		return type(v) == "boolean"
	elseif kind == "int" or kind == "float" then
		if type(v) ~= "number" or (kind == "int" and v ~= math.floor(v)) then
			return false
		end
		return (f.Min == nil or v >= f.Min) and (f.Max == nil or v <= f.Max)
	elseif kind == "enum" then
		if type(v) ~= "string" then
			return false
		end
		for _, c in f.Choices or {} do
			if c.Value == v then
				return true
			end
		end
		return false
	elseif kind == "list" then
		if type(v) ~= "table" then
			return false
		end
		local item = f.Item or { Type = "string" }
		local seen = {}
		for _, x in v do
			if not fitsRules(item, x) then
				return false
			end
			local k = tostring(x)
			if f.Unique and seen[k] then
				return false
			end
			seen[k] = true
		end
		return (f.MinItems == nil or #v >= f.MinItems) and (f.MaxItems == nil or #v <= f.MaxItems)
	end
	if type(v) ~= "string" then
		return false
	end
	local n = utf8.len(v) or #v
	return (f.MinLen == nil or n >= f.MinLen) and (f.MaxLen == nil or n <= f.MaxLen)
end

local function sameValue(a: any, b: any): boolean
	if type(a) ~= "table" or type(b) ~= "table" then
		return a == b
	end
	if #a ~= #b then
		return false
	end
	for i = 1, #a do
		if a[i] ~= b[i] then
			return false
		end
	end
	return true
end

-- Keys H7 keeps (h7_manifest::keys): in every mode, and outside a
-- plugin's own surface.
local CORE_KEYS = { "ctrl+c", "ctrl+d", "ctrl+r", "ctrl+n", "ctrl+j", "ctrl+o", "alt+o", "ctrl+v", "alt+v", "ctrl+w",
	"ctrl+up", "ctrl+down", "ctrl+home", "ctrl+end" }
local INPUT_KEYS = { "enter", "shift+enter", "alt+enter", "ctrl+enter", "esc", "tab", "shift+tab", "up", "down", "left",
	"right", "home", "end", "pageup", "pagedown", "backspace", "delete" }

-- Is key one no action of mode may have, as the key map decides: H7's own
-- first key, the bare leader, or esc or ctrl+c after the first key?
local function reservedKey(key: string, mode: string?, leader: string): boolean
	local parts = string.split(string.lower(key), " ")
	local first = parts[1] or ""
	for i = 2, #parts do
		local k = parts[i]
		if k == "esc" or string.sub(k, -4) == "+esc" or k == "ctrl+c" then
			return true
		end
	end
	if string.lower(key) == leader or table.find(CORE_KEYS, first) then
		return true
	end
	return mode ~= "surface" and (table.find(INPUT_KEYS, first) ~= nil or utf8.len(first) == 1)
end

function Future:_settle(value, err, state: string?)
	if self._state ~= "pending" then
		return
	end
	self._value, self._err = value, err
	self._state = state or (if err then "failed" else "done")
	for _, co in self._waiters do
		self._sched.resume(co)
	end
	for _, fn in self._thens do
		self._sched.spawn(fn, self._value, self._err)
	end
	self._waiters, self._thens = {}, {}
end

function Future:Await()
	self._observed = true
	local co = coroutine.running()
	if self._later and co and self._sched.sync[co] then
		self._sched.mayWait("Await")
	end
	if self._state == "pending" then
		local sched = self._sched
		local co = sched.mayWait("Await")
		local parked, owner = 0, sched.owners[co]
		for other, f in sched.waiting do
			if f ~= true and sched.owners[other] == owner then
				parked += 1
			end
		end
		if parked >= MAX_PARKED then
			-- H7 ends the task: nothing in it can catch this.
			sched.fail(co, "h7/too_many", "a plugin has at most " .. MAX_PARKED .. " tasks waiting at once")
			coroutine.yield()
		end
		table.insert(self._waiters, co)
		sched.waiting[co] = self
		coroutine.yield()
	end
	return self._value, self._err
end

function Future:Then(fn)
	self._observed = true
	if self._state == "pending" then
		table.insert(self._thens, fn)
	else
		self._sched.spawn(fn, self._value, self._err)
	end
	return self
end

--- As in H7, a Sleep's timer and a Spawn's task go too: a Spawn that has
--- not run yet never runs, and one that waits stops there.
function Future:Cancel()
	if self._state ~= "pending" then
		return
	end
	if self._timer then
		self._timer.live = false
	end
	if self._task then
		self._sched.kill(self._task)
	end
	self:_settle(nil, h7error("h7/cancelled", "the future was cancelled"), "cancelled")
end

function Future:State()
	return self._state
end

local Signal = {}
Signal.__index = Signal

local function newSignal(sched)
	return setmetatable({ _conns = {}, _sched = sched }, Signal)
end

--- A connection made in a plugin task belongs to that instance: Restart
--- disconnects it, even on a signal the harness owns (a session value).
function Signal:Connect(fn)
	assert(type(fn) == "function", "Connect needs a function")
	local owner = self._sched.current
	local conn = { Connected = true, _fn = fn, _owner = owner }
	function conn.Disconnect(c)
		c.Connected = false
	end
	table.insert(self._conns, conn)
	if owner and owner.conns then
		table.insert(owner.conns, conn)
	end
	return conn
end

function Signal:Once(fn)
	local conn
	conn = self:Connect(function(...)
		conn:Disconnect()
		fn(...)
	end)
	return conn
end

function Signal:Wait()
	local co = self._sched.mayWait("Wait")
	self:Once(function(...)
		self._sched.resume(co, ...)
	end)
	self._sched.waiting[co] = true
	return coroutine.yield()
end

function Signal:_fire(...)
	for _, conn in table.clone(self._conns) do
		if conn.Connected then
			self._sched.spawnAs(conn._owner or self._sched.current or self._sched.active, conn._fn, ...)
		end
	end
end

local function state(sched, initial)
	local v = initial
	local value
	value = newValue({
		_get = function()
			return v
		end,
		_set = function(new)
			if new == v then
				return
			end
			v = new
			value.Changed:_fire(new)
		end,
		Changed = newSignal(sched),
	})
	return value
end

local function derived(sched, fn)
	return newValue({ _get = fn, Changed = newSignal(sched) })
end

local newScope

function newScope(sched)
	local scope = { _cleanups = {} }
	function scope.Value(_self, initial)
		return state(sched, initial)
	end
	function scope.Computed(_self, fn)
		return derived(sched, function()
			return fn(use, newScope(sched))
		end)
	end
	function scope.ForValues(_self, list, fn)
		return derived(sched, function()
			local out = {}
			for i, item in use(list) or {} do
				out[i] = fn(use, newScope(sched), item)
			end
			return out
		end)
	end
	function scope.ForPairs(_self, map, fn)
		return derived(sched, function()
			local out = {}
			for k, v in use(map) or {} do
				local k2, v2 = fn(use, newScope(sched), k, v)
				out[k2] = v2
			end
			return out
		end)
	end
	function scope.Observer(_self, value)
		-- A derived value (no Set) is read again at each settle.
		if isValue(value) and not value._set then
			local ok, last = pcall(value._get)
			local entry = {
				value = value,
				last = if ok then last else nil,
				owner = sched.current or sched.active,
				live = true,
			}
			table.insert(sched.observed, entry)
			-- A Changed the harness fires itself (h:SetSetting) is not
			-- fired again.
			value.Changed:Connect(function(new)
				entry.last = new
			end)
		end
		return {
			OnChange = function(_o, fn)
				local conn = value.Changed:Connect(fn)
				return function()
					conn:Disconnect()
				end
			end,
			OnBind = function(_o, fn)
				fn()
				local conn = value.Changed:Connect(fn)
				return function()
					conn:Disconnect()
				end
			end,
		}
	end
	function scope.Cleanup(_self, what)
		table.insert(scope._cleanups, what)
	end
	function scope.Inner(_self)
		local inner = newScope(sched)
		table.insert(scope._cleanups, inner)
		return inner
	end
	function scope.Destroy(_self)
		local list = scope._cleanups
		scope._cleanups = {}
		for i = #list, 1, -1 do
			local what = list[i]
			if type(what) == "function" then
				what()
			elseif type(what) == "table" then
				local stop = what.Destroy or what.Disconnect or what.Remove
				if stop then
					stop(what)
				end
			end
		end
	end
	return scope
end

local function handle(remove)
	return {
		Remove = function(_self)
			remove()
		end,
	}
end

local function removeFrom(list, item)
	return function()
		for i, x in list do
			if x == item then
				table.remove(list, i)
				return
			end
		end
	end
end

------------------------------------------------------------------------
-- Modules

--- A `require` for the file `from`, run in `env`. Each module gets a
--- `require` of its own, relative to its own path, through a view of `env`
--- (globals it sets still land in `env`). All of them share one cache.
local function requirer(env, from: string, cache: any?)
	local modules = cache or {}
	return function(request: string)
		assert(type(request) == "string", "require needs a path")
		local view = setmetatable({}, { __index = env, __newindex = env })
		local chunk, path = native.load(from, request, view)
		local hit = modules[path]
		if hit == false then
			error("require cycle through " .. path, 2)
		elseif hit ~= nil then
			return hit.value
		end
		rawset(view, "require", requirer(env, path, modules))
		modules[path] = false
		local value = chunk()
		modules[path] = { value = value }
		return value
	end
end

------------------------------------------------------------------------
-- The harness

local H7TestHarness = {}
H7TestHarness.__index = H7TestHarness

--- A derived value the harness keeps, so a change to the data under it
--- (a store write, a Git status, a new subagent) fires its Changed.
local function watched(h, owner, fn)
	local value = derived(h._sched, fn)
	local ok, last = pcall(fn)
	table.insert(h._watches, { value = value, owner = owner, fn = fn, last = if ok then last else nil })
	return value
end

-- True when version a is newer than b, by semver: numbers first, a
-- release above its pre-releases, then the pre-release identifiers one by
-- one (numbers as numbers and below words).
local function newer(a: string, b: string): boolean
	local function parts(v: string): ({ number }, { string }?)
		local core, pre = string.match(v, "^([^-+]*)%-?([^+]*)")
		local nums = {}
		for n in string.gmatch(core or "", "[^.]+") do
			table.insert(nums, tonumber(n) or 0)
		end
		return nums, if pre and pre ~= "" then string.split(pre, ".") else nil
	end
	local na, pa = parts(a)
	local nb, pb = parts(b)
	for i = 1, math.max(#na, #nb) do
		local x, y = na[i] or 0, nb[i] or 0
		if x ~= y then
			return x > y
		end
	end
	if pa == nil or pb == nil then
		return pa == nil and pb ~= nil
	end
	for i = 1, math.max(#pa, #pb) do
		local x, y = pa[i], pb[i]
		if x == nil or y == nil then
			return y == nil
		elseif x ~= y then
			local nx = if string.match(x, "^%d+$") then tonumber(x) else nil
			local ny = if string.match(y, "^%d+$") then tonumber(y) else nil
			if nx and ny then
				return nx > ny
			elseif nx or ny then
				return ny ~= nil
			end
			return x > y
		end
	end
	return false
end

--- Fire Changed on every kept value whose result differs from the last one.
--- A restarted instance's values are dropped.
local function refresh(h)
	local kept = {}
	for _, w in h._watches do
		if w.owner.live ~= false then
			table.insert(kept, w)
		end
	end
	h._watches = kept
	for _, w in kept do
		local ok, new = pcall(w.fn)
		if ok and not H7TestHarness._equal(w.last, new) then
			w.last = new
			w.value.Changed:_fire(new)
		end
	end
end

local function settingDecl(key: string)
	local decl = (manifest.settings or {})[key]
	if decl == nil then
		error("no setting " .. key .. " in plugin.toml [settings]", 3)
	end
	return decl
end

-- The getter that reads each setting type, without Maybe (h7-server
-- services/settings.rs Getter::of).
local SETTING_GETTER = {
	bool = "Bool",
	int = "Number",
	float = "Number",
	list = "List",
	string = "String",
	enum = "String",
	path = "String",
	model = "String",
}

-- The text types, where MaybeString reads "" as unset.
local SETTING_TEXT = { string = true, path = true, model = true }

--- The declaration getter (Bool, MaybeBool, ...) reads key by, refusing
--- what H7 refuses, in its words (services/settings.rs read): an
--- undeclared key, a secret, a getter of another type, and a plain getter
--- on an optional setting with no default.
local function settingRead(key: string, getter: string)
	local decl = (manifest.settings or {})[key]
	if decl == nil then
		error("h7/bad_argument: " .. key .. " is not a declared setting", 3)
	end
	if decl.secret then
		error("h7/bad_argument: " .. key .. " is a secret: read it with Secrets", 3)
	end
	local maybe = string.sub(getter, 1, 5) == "Maybe"
	local base = if maybe then string.sub(getter, 6) else getter
	local kind = decl.type or "string"
	local want = SETTING_GETTER[kind] or "String"
	if base ~= want then
		error(
			"h7/bad_argument: "
				.. key
				.. " is a setting of type "
				.. kind
				.. ": read it with "
				.. (if maybe then "Maybe" else "")
				.. want,
			3
		)
	end
	if not maybe and decl.optional and decl.default == nil then
		error("h7/bad_argument: " .. key .. " is optional with no default: read it with Maybe" .. base, 3)
	end
	return decl
end

--- Whether v is a value of type kind (item: a list's item type, a name or
--- a table with type), as config.toml's checks take it; why not if not.
local function settingFits(decl, kind: string, v): (boolean, string?)
	if kind == "bool" then
		return type(v) == "boolean", "a bool"
	elseif kind == "int" or kind == "float" then
		if type(v) ~= "number" or (kind == "int" and v ~= math.floor(v)) then
			return false, if kind == "int" then "a whole number" else "a number"
		end
		if (decl.min ~= nil and v < decl.min) or (decl.max ~= nil and v > decl.max) then
			return false, "a number in its min and max"
		end
		return true
	elseif kind == "enum" then
		for _, allowed in decl.values or {} do
			if v == allowed then
				return true
			end
		end
		return false, "one of its values"
	elseif kind == "list" then
		if type(v) ~= "table" then
			return false, "a list"
		end
		local item = decl.item or "string"
		local itemDecl = if type(item) == "table" then item else { type = item }
		for _, x in v do
			if not settingFits(itemDecl, itemDecl.type or "string", x) then
				return false, "a list of " .. tostring(itemDecl.type or "string")
			end
		end
		return true
	end
	return type(v) == "string", "text"
end

--- SetSetting's check: nil unsets; any other value must fit the
--- declaration, as H7 refuses a config.toml value that does not.
local function settingValid(key: string, decl, value)
	if value == nil then
		return
	end
	local ok, want = settingFits(decl, decl.type or "string", value)
	if not ok then
		error("h7/setting_invalid: " .. key .. " takes " .. tostring(want) .. ", not " .. tostring(value), 3)
	end
end

local function storeDecl(name: string)
	local stores = ((manifest.storage or {}).stores or {})
	local decl = stores[name]
	if decl == nil then
		-- As the host: an undeclared store is a bad argument.
		error("h7/bad_argument: " .. name .. " is not a declared store in plugin.toml [storage.stores]", 3)
	end
	return decl
end

-- Every colour token of apis/theme/Theme.d.luau: a palette gives each one.
local TOKENS = {
	"bg", "fg", "t0", "t0b", "t1", "t2", "t3", "t4", "hair", "faint", "cursor",
	"accent", "accent_dim", "accent_deep", "ok", "warn", "err", "err_dim",
	"user_bg", "user_mark", "user_fg", "assistant", "strong", "code", "heading",
	"code_kw", "code_str", "lnum", "tool_text",
	"look", "edit", "create", "run", "fail", "web", "mcp", "agent", "think", "think_txt", "plan",
	"add_fg", "del_fg", "add_bg", "del_bg", "diff_txt", "sel_bg", "meter_on", "meter_off",
	"agent_band", "agent_rail", "head_bg", "badge_bg", "badge_fg",
	"src_h7", "src_claude", "src_user", "src_project", "src_skill", "src_plugin", "src_script",
	"gold", "forge_1", "forge_2", "forge_3", "forge_4", "forge_light",
}

-- The motion tokens H7 knows before the motion plugin sets any.
local BUILT_IN_MS = {
	instant = 0, fast = 120, normal = 240, slow = 480, step = 80,
	generation = 330, refresh = 1000, pulse = 1200, sweep = 2200, rest = 3800,
}

local function rgb(color): { number }?
	if type(color) ~= "string" or not string.match(color, "^#%x%x%x%x%x%x$") then
		return nil
	end
	return {
		tonumber(string.sub(color, 2, 3), 16),
		tonumber(string.sub(color, 4, 5), 16),
		tonumber(string.sub(color, 6, 7), 16),
	}
end

-- Relative luminance and contrast ratio (WCAG 2), as the Theme host works them out.
local function luminance(c: { number }): number
	local function channel(v: number): number
		v /= 255
		return if v <= 0.03928 then v / 12.92 else ((v + 0.055) / 1.055) ^ 2.4
	end
	return 0.2126 * channel(c[1]) + 0.7152 * channel(c[2]) + 0.0722 * channel(c[3])
end

local function contrast(a: { number }, b: { number }): number
	local la, lb = luminance(a), luminance(b)
	return (math.max(la, lb) + 0.05) / (math.min(la, lb) + 0.05)
end

-- A light palette: its bg contrasts more with black than with white.
local function isLight(bg): boolean
	local c = rgb(bg)
	return c ~= nil and contrast(c, { 0, 0, 0 }) > contrast(c, { 255, 255, 255 })
end

-- Why Theme:Register refuses `palette`, or nil.
local function paletteProblem(palette): string?
	-- As the host converts it: anything but a table is a bad argument.
	if type(palette) ~= "table" then
		return "h7/bad_argument: a palette is a table of colours"
	end
	local missing = {}
	for _, token in TOKENS do
		if palette[token] == nil then
			table.insert(missing, token)
		end
	end
	if #missing > 0 then
		return "h7/theme_incomplete: the palette has no " .. table.concat(missing, ", ") .. ": give every token"
	end
	-- The host refuses a key that is not a token, as a misspelt one would
	-- otherwise go unnoticed.
	local known = {}
	for _, token in TOKENS do
		known[token] = true
	end
	local extra = {}
	for key in palette do
		if not known[key] then
			table.insert(extra, tostring(key))
		end
	end
	if #extra > 0 then
		table.sort(extra)
		return "h7/theme_incomplete: "
			.. string.format("%q", extra[1])
			.. " is not a token: a palette gives the tokens and bg, nothing else"
	end
	for key, value in palette do
		if rgb(value) == nil then
			return "h7/theme_incomplete: " .. tostring(key) .. " is " .. tostring(value) .. ": a colour is \"#rrggbb\""
		end
	end
	local ratio = contrast(rgb(palette.fg) :: any, rgb(palette.bg) :: any)
	if ratio < 3 then
		return string.format("h7/theme_contrast: fg on bg has a contrast of %.2f; a palette needs 3 or more", ratio)
	end
	return nil
end

-- Claude Code as Backends lists it: the choices H7's catalog gives.
local function claudeBackend()
	local function choice(id: string, label: string, description: string)
		return { Id = id, Label = label, Description = description }
	end
	return {
		Id = "claude",
		Name = "Claude Code",
		Enabled = true,
		Experimental = false,
		Caps = {
			Steer = false,
			Fork = true,
			Resume = true,
			Effort = true,
			Plan = true,
			Mcp = true,
			Subagents = true,
			UsageLimits = true,
		},
		Modes = {
			choice("default", "default", "Ask before edits and commands"),
			choice("acceptEdits", "acceptEdits", "Make edits without asking; ask before commands"),
			choice("plan", "plan", "Read and plan only; change nothing"),
			choice("auto", "auto", "Claude checks each action and runs the safe ones without asking"),
			choice("bypassPermissions", "bypassPermissions", "Never ask (only where the CLI allows it)"),
		},
		Models = {
			choice("default", "default", "Your account's default model"),
			choice("opus", "opus", "The most capable, for complex work"),
			choice("sonnet", "sonnet", "Fast and capable, for everyday tasks"),
			choice("haiku", "haiku", "The fastest, for quick answers"),
		},
		Efforts = {
			choice("low", "low", ""),
			choice("medium", "medium", ""),
			choice("high", "high", ""),
			choice("xhigh", "xhigh", ""),
			choice("max", "max", ""),
		},
	}
end

function H7TestHarness:_store(name: string)
	local store = self._stores[name]
	if not store then
		local decl = storeDecl(name)
		store = { version = decl.version or 1, data = {} }
		self._stores[name] = store
	end
	return store
end

local function statusFor(h, folder)
	-- A Session stands for its thread's folder.
	if type(folder) == "table" then
		folder = folder.Cwd
	end
	local best, bestLen = nil, -1
	for path, status in h._git do
		if (folder == path or string.sub(folder, 1, #path + 1) == path .. "/") and #path > bestLen then
			best, bestLen = status, #path
		end
	end
	return best
end

--- A folder as Workspace compares it: / only, no . or .., no trailing
--- slash, lower case.
local function keyOf(path: string): string
	local parts = {}
	local p = string.gsub(path, "\\", "/")
	local root = string.match(p, "^%a:/") or string.match(p, "^/") or ""
	for part in string.gmatch(string.sub(p, #root + 1), "[^/]+") do
		if part == ".." then
			table.remove(parts)
		elseif part ~= "." then
			table.insert(parts, part)
		end
	end
	return string.lower(root .. table.concat(parts, "/"))
end

--- The worktree list of the repository holding folder (h.Git:SetWorktrees),
--- or nil.
local function worktreesOf(h, folder: string)
	local key = keyOf(folder)
	for _, repo in h._worktrees do
		for _, t in repo.trees do
			local tk = keyOf(t.Path)
			if key == tk or string.sub(key, 1, #tk + 1) == tk .. "/" then
				return repo.trees
			end
		end
	end
	return nil
end

--- a is b or below it, as keys.
local function under(a: string, b: string): boolean
	local ka, kb = keyOf(a), keyOf(b)
	return ka == kb or string.sub(ka, 1, #kb + 1) == kb .. "/"
end

--- A thread H7 holds, as $workspace and Workspace count them: dormant
--- ones too (restored threads start dormant). An "ended" FakeSession
--- stands for a closed thread, which H7 no longer holds.
local function held(s): boolean
	return s.State:Get() ~= "ended"
end

--- path is in $workspace: a held thread's folder or below it.
local function inWorkspace(h, path: string): boolean
	for _, s in h._sessions do
		if held(s) and under(path, s.Cwd) then
			return true
		end
	end
	return false
end

--- A full path, as Workspace takes one: /x, C:/x, C:\x or \\server\share.
--- Both forms on every system, so a spec runs anywhere.
local function isFull(path: string): boolean
	return string.match(path, "^/") ~= nil or string.match(path, "^\\\\") ~= nil or string.match(path, "^%a:[/\\]") ~= nil
end

--- The folder whose .h7/config.toml Settings:For applies for folder: the
--- repository holding it (h.Git:SetStatus's folder, or that status's
--- Root), else folder itself, as H7 reads the repository root's file.
local function settingsRoot(h, folder: string): string
	local best, bestLen = folder, -1
	for path, status in h._git do
		local key = keyOf(path)
		if under(folder, path) and #key > bestLen then
			best, bestLen = (type(status) == "table" and status.Root) or path, #key
		end
	end
	return best
end

--- A setting's value, from the folder's file when folder (a path or a
--- Session) is given and may set it: the key is declared folder = true,
--- is no secret and has no hosts, and the folder is in $workspace. The
--- file is the repository root's (settingsRoot), matched as a key.
function H7TestHarness:_setting(key: string, folder: any?)
	local decl = settingDecl(key)
	if type(folder) == "table" then
		folder = folder.Cwd
	end
	local hosts = decl.hosts ~= nil and #decl.hosts > 0
	if type(folder) == "string" and decl.folder and not decl.secret and not hosts and inWorkspace(self, folder) then
		local root = keyOf(settingsRoot(self, folder))
		for path, values in self._folderSettings do
			if keyOf(path) == root and values[key] ~= nil then
				return values[key]
			end
		end
	end
	local v = self._settings[key]
	if v == nil then
		v = decl.default
	end
	return v
end

--- statusFor as Git:Status and Git:Watch give it: nil for a folder
--- outside $workspace. A Session is always in it.
local function visibleStatus(h, folder)
	if type(folder) == "string" and not inWorkspace(h, folder) then
		return nil
	end
	return statusFor(h, folder)
end

--- path is strictly below root, as keys.
local function below(path: string, root: string): boolean
	local kp, kr = keyOf(path), keyOf(root)
	return string.sub(kp, 1, #kr + 1) == kr .. "/"
end

------------------------------------------------------------------------
-- Fs: an in-memory file tree, h.Fs (apis/fs/Fs.d.luau)

local FS_MAX_READ = 1024 * 1024
-- The agents' folders in the user's home: never read or written.
local FS_AGENT_HOMES = { [".claude"] = true, [".claude.json"] = true, [".codex"] = true, [".gemini"] = true }
-- Where no plugin writes, below the folder a declared path starts from.
local FS_PROTECTED = {
	{ ".claude" },
	{ ".claude.json" },
	{ ".codex" },
	{ ".gemini" },
	{ ".mcp.json" },
	{ ".git" },
	{ ".gitconfig" },
	{ ".config", "git" },
	{ ".h7" },
}

--- The H7 home, the user's home (the folder that holds it) and the
--- plugin's $data, as h7:About() gives Home.
local function fsHomes(h)
	local home = h._about.Home or "/home/tester/.h7"
	local user = string.match(home, "^(.*)[/\\]") or home
	return home, user, home .. "/plugin-data/" .. PLUGIN .. "/files"
end

--- The token path starts with ("data", "home", ...) and the rest after it.
local function fsToken(path: string): (string?, string)
	local token, rest = string.match(path, "^%$(%a+)[/\\]?(.*)$")
	return token, rest or ""
end

--- path with / only and no . or .., if it is absolute.
local function fsNorm(path: string): string?
	local p = string.gsub(path, "\\", "/")
	local root = string.match(p, "^%a:/") or string.match(p, "^/")
	if not root then
		return nil
	end
	local parts = {}
	for part in string.gmatch(string.sub(p, #root + 1), "[^/]+") do
		if part == ".." then
			table.remove(parts)
		elseif part ~= "." then
			table.insert(parts, part)
		end
	end
	return root .. table.concat(parts, "/")
end

--- A path a method or h.Fs is given, $data or $home expanded, as fsNorm
--- gives it; nil and an H7Error when it is relative or names $workspace.
local function fsPath(h, path): (string?, any)
	if type(path) ~= "string" then
		return nil, h7error("h7/bad_argument", "a path is a string")
	end
	local _, user, data = fsHomes(h)
	local token, rest = fsToken(path)
	local full = path
	if token == "data" then
		full = data .. "/" .. rest
	elseif token == "home" then
		full = user .. "/" .. rest
	elseif token == "workspace" then
		return nil, h7error("h7/bad_argument", path .. ": $workspace is every thread's folder; give the folder itself")
	elseif token ~= nil then
		return nil, h7error("h7/bad_argument", path .. ": a path may start with $data or $home")
	end
	local p = fsNorm(full)
	if not p then
		return nil, h7error("h7/bad_argument", path .. " is relative: give a whole path, or start it with $data or $home")
	end
	return p, nil
end

--- The parts of path below base, as keys.
local function fsNamesBelow(path: string, base: string): { string }
	local kp, kb = keyOf(path), keyOf(base)
	local rest = if kp == kb then "" else string.sub(kp, #kb + 2)
	if kb == "" or string.sub(kb, -1) == "/" then
		rest = string.sub(kp, #kb + 1)
	end
	local names = {}
	for part in string.gmatch(rest, "[^/]+") do
		table.insert(names, part)
	end
	return names
end

--- The first FS_PROTECTED name in names, joined by /.
local function fsProtected(names: { string }): string?
	for _, seq in FS_PROTECTED do
		for i = 1, #names - #seq + 1 do
			local all = true
			for j, name in seq do
				if names[i + j - 1] ~= name then
					all = false
					break
				end
			end
			if all then
				return table.concat(seq, "/")
			end
		end
	end
	return nil
end

--- Whether a file in h.Fs is below key: key is a folder.
local function fsIsDir(h, key: string): boolean
	if key == "/" or string.match(key, "^%a:/$") then
		return true
	end
	for k in h.Fs._files do
		if string.sub(k, 1, #key + 1) == key .. "/" then
			return true
		end
	end
	return false
end

--- path is in a worktree root of the repository with trees, as
--- Git:AddWorktree checks it: $workspace; <MainRoot>.worktrees/; the
--- plugin's $data (<Home>/plugin-data/<name>/files, Home as h7:About
--- gives it); or the folder the plugin's `dir` setting names (relative to
--- the main repository), when the plugin declares one and it is set.
local function inWorktreeRoot(h, trees, path: string): boolean
	if inWorkspace(h, path) then
		return true
	end
	local home = h._about.Home or "/home/tester/.h7"
	if below(path, home .. "/plugin-data/" .. PLUGIN .. "/files") then
		return true
	end
	for _, t in trees do
		if t.Main then
			if below(path, t.Path .. ".worktrees") then
				return true
			end
			local decl = (manifest.settings or {}).dir
			local dir = if decl then h:_setting("dir") else nil
			if type(dir) == "string" and dir ~= "" then
				local absolute = string.match(dir, "^/") or string.match(dir, "^\\") or string.match(dir, "^%a:[/\\]")
				local root = if absolute then dir else t.Path .. "/" .. dir
				-- Never the user's home or a folder holding it.
				local user = string.match(home, "^(.*)[/\\]") or home
				if not under(user, root) and below(path, root) then
					return true
				end
			end
			return false
		end
	end
	return false
end

--- The rule of StartSpec.Cwd: in $workspace, or a linked worktree of a
--- repository in $workspace that is in one of its worktree roots.
local function mayStartIn(h, cwd: string): boolean
	if inWorkspace(h, cwd) then
		return true
	end
	for _, repo in h._worktrees do
		local listed, reached = false, false
		for _, t in repo.trees do
			if not t.Main and keyOf(t.Path) == keyOf(cwd) then
				listed = true
			end
			if inWorkspace(h, t.Path) then
				reached = true
			end
		end
		if listed and reached and inWorktreeRoot(h, repo.trees, cwd) then
			return true
		end
	end
	return false
end

--- A Git write: recorded in h.Git.Calls, then failed as h.Git:Fail asked,
--- else applied to the folder's worktree list by fn. A folder outside
--- $workspace fails with h7/git_denied, as in Git.d.luau.
local function gitWrite(h, method: string, call: string, fn, folder: string)
	local sched = h._sched
	table.insert(h.Git.Calls, call)
	local err = h.Git._fails[method]
	if err then
		h.Git._fails[method] = nil
		return failed(sched, err.code, err.message)
	end
	if not inWorkspace(h, folder) then
		return failed(sched, "h7/git_denied", folder .. " is outside $workspace")
	end
	local trees = worktreesOf(h, folder)
	if not trees then
		return failed(sched, "h7/git_failed", folder .. " is not in a git repository")
	end
	local value, problem = fn(trees)
	if problem then
		return failed(sched, problem.code, problem.message)
	end
	refresh(h)
	return done(sched, value)
end

--- A thread target's chat id. A Session whose agent has not started has
--- no chat yet: nil, as the host gives (h7/store_no_chat).
local function chatKey(target): string?
	if type(target) == "table" then
		return target.ChatId:Get()
	end
	return tostring(target)
end

local function recordKey(decl, target): string?
	if decl.scope ~= "folder" and decl.scope ~= "thread" then
		-- A global record keeps its one value under "".
		return ""
	end
	if type(target) ~= "table" then
		return tostring(target)
	end
	if decl.scope == "folder" then
		return target.Cwd
	end
	return chatKey(target)
end

--- Why `value` does not match a store schema (spec 8.2), or nil. A type
--- is "string", "number", "boolean", "any", "<type>[]", "<type>?" or a
--- table of fields. A store with no schema takes anything.
local function schemaProblem(schema, value, where: string): string?
	if schema == nil then
		return nil
	end
	if type(schema) == "table" then
		if type(value) ~= "table" then
			return where .. " should be a table, got " .. typeof(value)
		end
		for field, t in schema do
			local problem = schemaProblem(t, value[field], where .. "." .. tostring(field))
			if problem then
				return problem
			end
		end
		for field in value do
			if schema[field] == nil then
				return where .. "." .. tostring(field) .. " is not in the schema"
			end
		end
		return nil
	end
	local t = tostring(schema)
	if string.sub(t, -1) == "?" then
		return if value == nil then nil else schemaProblem(string.sub(t, 1, -2), value, where)
	end
	if value == nil then
		return where .. " is missing (" .. t .. ")"
	end
	if string.sub(t, -2) == "[]" then
		if type(value) ~= "table" then
			return where .. " should be a list, got " .. typeof(value)
		end
		local n = 0
		for _ in value do
			n += 1
		end
		if n ~= #value then
			return where .. " should be a list"
		end
		for i, item in value do
			local problem = schemaProblem(string.sub(t, 1, -3), item, where .. "[" .. i .. "]")
			if problem then
				return problem
			end
		end
		return nil
	end
	if t == "any" then
		return nil
	end
	if t ~= "string" and t ~= "number" and t ~= "boolean" then
		return where .. " has an unknown schema type " .. t
	end
	if type(value) ~= t then
		return where .. " should be a " .. t .. ", got " .. typeof(value)
	end
	return nil
end

-- One loaded plugin: its services, handlers, timers and registrations.
local function newInstance(h)
	local sched = h._sched
	local inst = {
		services = {},
		signals = {},
		segments = {},
		decorations = {},
		customRows = {},
		surfaces = {},
		commands = {},
		-- Tools:Register specs, by tool name.
		tools = {},
		keys = {},
		-- Connections made by this instance's tasks; Restart cuts them.
		conns = {},
		-- Storage:Migrate steps: store -> from version -> fn.
		migrations = {},
		-- Setting values handed out, in order: { key, value }.
		settingValues = {},
		-- The same, by getter, key and folder.
		settingIndex = {},
		live = true,
	}
	for service, names in SIGNALS do
		inst.signals[service] = {}
		for _, name in names do
			inst.signals[service][name] = newSignal(sched)
		end
	end

	local function future(value)
		return done(sched, value)
	end
	local function missing(service: string, method: string)
		return function()
			error(service .. ":" .. method .. " is not in the test harness yet", 2)
		end
	end
	local function withSignals(service: string, t)
		for name, sig in inst.signals[service] or {} do
			if deniedScope(service, name) == nil then
				t[name] = sig
			end
		end
		return setmetatable(t, {
			__index = function(_, key)
				local scope = deniedScope(service, key)
				if scope then
					error(
						"h7/scope_denied: "
							.. PLUGIN
							.. " may not call "
							.. service
							.. "."
							.. key
							.. ": add "
							.. scope
							.. " to [services] "
							.. string.lower(service)
							.. " in plugin.toml",
						2
					)
				end
				return missing(service, key)
			end,
		})
	end

	local build = {}
	local granted

	function build.Sessions()
		return withSignals("Sessions", {
			All = watched(h, inst, function()
				return table.clone(h._sessions)
			end),
			Get = function(_self, id)
				for _, s in h._sessions do
					if s.Id == id then
						return s
					end
				end
				return nil
			end,
			ByChat = function(_self, chatId)
				for _, s in h._sessions do
					if s.ChatId:Get() == chatId then
						return s
					end
				end
				return nil
			end,
		})
	end

	local function chatInfo(session)
		local cid = session.ChatId:Get()
		if cid == nil then
			return nil
		end
		local chat = h._chats[cid] or {}
		return {
			Id = cid,
			Name = chat.Name,
			NamedBy = chat.NamedBy,
			Pinned = chat.Pinned or false,
			Cwd = session.Cwd,
			UpdatedAtMs = sched.now,
		}
	end
	inst.chatInfo = chatInfo

	function build.Chat()
		return withSignals("Chat", {
			Get = function(self, chatId)
				local s = inst.services.Sessions and inst.services.Sessions:ByChat(chatId)
				if not s then
					for _, x in h._sessions do
						if x.ChatId:Get() == chatId then
							s = x
						end
					end
				end
				return if s then chatInfo(s) else nil
			end,
			Of = function(_self, session)
				return chatInfo(session)
			end,
			Transcript = function(_self, session, limit)
				-- Only Claude's chats can be read (History has no other port).
				if session.Backend ~= "claude" then
					return failed(sched, "h7/unavailable", "Chat:Transcript: " .. tostring(session.Backend) .. " chats cannot be read yet")
				end
				if limit ~= nil and (type(limit) ~= "number" or limit ~= limit or limit < 1) then
					error("h7/bad_argument: Chat:Transcript: limit is a number, 1 or more", 2)
				end
				-- Default 500, at most 5000, the newest kept.
				limit = math.min(math.floor(limit or 500), 5000)
				local entries = if session.ChatId:Get() == nil then {} else session._entries
				local first = math.max(1, #entries - limit + 1)
				return future(copy(table.move(entries, first, #entries, 1, {})))
			end,
			Rename = function(_self, session, name)
				name = cleanName(name) or ""
				local cid = session.ChatId:Get()
				if cid == nil then
					error("h7/unavailable: Chat:Rename: the thread has no chat yet (it has not sent a message)", 2)
				end
				h._chats[cid] = h._chats[cid] or {}
				-- "" removes the name.
				local named = if name == "" then nil else name
				h._chats[cid].Name, h._chats[cid].NamedBy = named, if named then PLUGIN else nil
				session.Name:Set(named)
				inst.signals.Chat.Changed:_fire(chatInfo(session))
				return if name == "" then nil else name
			end,
			Pin = function(_self, session, pinned)
				local cid = session.ChatId:Get()
				if cid == nil then
					error("h7/unavailable: Chat:Pin: the thread has no chat yet (it has not sent a message)", 2)
				end
				do
					h._chats[cid] = h._chats[cid] or {}
					h._chats[cid].Pinned = pinned
					inst.signals.Chat.Changed:_fire(chatInfo(session))
				end
			end,
			-- A new thread in the same folder with the transcript (up to
			-- AtEntry), named opts.Name or "fork: <name or title>".
			Fork = function(_self, session, opts)
				local cid = session.ChatId:Get()
				if cid == nil then
					return failed(sched, "h7/unavailable", "Chat:Fork: this thread has no chat to fork yet")
				end
				opts = opts or {}
				local entries = {}
				for _, entry in session._entries do
					table.insert(entries, copy(entry))
					if opts.AtEntry and entry.Id == opts.AtEntry then
						break
					end
				end
				local chat = h._chats[cid] or {}
				local name = opts.Name or ("fork: " .. (chat.Name or session.Title:Get()))
				local new = h:Session({ Cwd = session.Cwd, Transcript = entries })
				local newId = new.ChatId:Get()
				h._chats[newId] = { Name = name, NamedBy = PLUGIN }
				new.Name:Set(name)
				table.insert(h.Chat.Forks, { From = session.Id, To = new.Id, Name = name, AtEntry = opts.AtEntry, Entries = #entries })
				return future(new)
			end,
		})
	end

	function build.Model()
		-- What H7 refuses with h7/model_invalid before any CLI runs (ModelHost
		-- in h7-server's services/model.rs): nil when spec is fine.
		local function invalid(spec): string?
			local prompt = spec.Prompt
			if type(prompt) ~= "string" or string.match(prompt, "^%s*$") then
				return "Model:Complete needs a Prompt"
			end
			local n = spec.MaxTokens
			if n ~= nil and (type(n) ~= "number" or n ~= n or n < 1 or n > 64000 or n % 1 ~= 0) then
				return "MaxTokens is a whole number from 1 to 64000, not " .. tostring(n)
			end
			local ms = spec.TimeoutMs
			if ms ~= nil and (type(ms) ~= "number" or ms ~= ms or ms <= 0 or ms > 600000) then
				return "TimeoutMs is a number of milliseconds above 0 and at most 600000, not " .. tostring(ms)
			end
			local model = spec.Model
			if
				model ~= nil
				and (
					type(model) ~= "string"
					or #model == 0
					or #model > 64
					or string.sub(model, 1, 1) == "-"
					or string.find(model, "[^%w%._%-%[%]:]") ~= nil
				)
			then
				return "Model is a model name or alias such as haiku, not " .. tostring(model)
			end
			-- Only claude serves Model today.
			if spec.Backend ~= nil and spec.Backend ~= "claude" then
				return "Backend " .. tostring(spec.Backend) .. " is not an enabled backend that serves Model"
			end
			return nil
		end
		return setmetatable({
			Complete = function(_self, spec)
				table.insert(h.Model.Calls, copy(spec))
				local why = invalid(spec)
				if why then
					return failed(sched, "h7/model_invalid", why)
				end
				local reply = h.Model._reply
				if not reply then
					return failed(sched, "h7/model_failed", "the test set no reply (h.Model:Reply)")
				end
				local got = reply(copy(spec))
				if type(got) == "string" and string.sub(got, 1, 1) == "!" then
					return failed(sched, "h7/model_failed", string.sub(got, 2))
				end
				-- An H7Error fails the call with it.
				if type(got) == "table" and got.code ~= nil and got.Text == nil then
					return failed(sched, got.code, tostring(got.message))
				end
				-- An Answer's fields replace the defaults (CostUsd may be nil).
				local answer = if type(got) == "table" then got else { Text = tostring(got) }
				local text = tostring(answer.Text or "")
				return future({
					Text = text,
					Model = answer.Model or spec.Model or "haiku",
					InputTokens = answer.InputTokens or #spec.Prompt // 4,
					OutputTokens = answer.OutputTokens or #text // 4,
					CostUsd = if type(got) == "table" then answer.CostUsd else 0,
				})
			end,
			List = function(_self)
				return h.Model._list
			end,
		}, {
			__index = function(_, key)
				return missing("Model", key)
			end,
		})
	end

	function build.Settings()
		local function getters(folder)
			local function getter(kind)
				return function(_self, key)
					local decl = settingRead(key, kind)
					-- One value per getter, key and folder, so repeat calls do
					-- not grow the list h:SetSetting walks.
					local id = kind .. "\0" .. key .. "\0" .. (folder or "")
					local held = inst.settingIndex[id]
					if held then
						return held.value
					end
					local value = derived(sched, function()
						local v = h:_setting(key, folder)
						if kind == "List" and v == nil then
							return {}
						end
						-- MaybeString: a text setting set to "" is unset.
						if kind == "MaybeString" and v == "" and SETTING_TEXT[decl.type or "string"] then
							return nil
						end
						return v
					end)
					-- h:SetSetting fires its Changed.
					held = { key = key, value = value }
					inst.settingIndex[id] = held
					table.insert(inst.settingValues, held)
					return value
				end
			end
			return {
				Bool = getter("Bool"),
				MaybeBool = getter("MaybeBool"),
				Number = getter("Number"),
				MaybeNumber = getter("MaybeNumber"),
				String = getter("String"),
				MaybeString = getter("MaybeString"),
				List = getter("List"),
				MaybeList = getter("MaybeList"),
			}
		end
		local t = getters(nil)
		function t.For(_self, folder)
			-- A Session stands for its thread's folder.
			if type(folder) == "table" then
				folder = folder.Cwd
			end
			return getters(folder)
		end
		return withSignals("Settings", t)
	end

	function build.Storage()
		-- Run one recorded step. Builds the new data aside and swaps it in
		-- only when every value migrated and matches the schema. Otherwise
		-- the old data stays, the store is off and a problem says why.
		local function step(name, from, fn)
			local store = h:_store(name)
			local decl = storeDecl(name)
			local nested = not decl.record and (decl.scope == "folder" or decl.scope == "thread")
			-- Only the last step must reach the current schema. Earlier
			-- steps produce the shape of their own version.
			local last = from + 1 == (decl.version or 1)
			local function one(old, where: string)
				local new = fn(copy(old))
				local problem = if new == nil or not last then nil else schemaProblem(decl.schema, new, where)
				if problem then
					error(problem, 0)
				end
				return copy(new)
			end
			local ok, result = pcall(function()
				local out = {}
				for k, v in store.data do
					if nested then
						local inner = {}
						for ik, x in v do
							inner[ik] = one(x, "value")
						end
						out[k] = if next(inner) == nil then nil else inner
					else
						out[k] = one(v, "value")
					end
				end
				return out
			end)
			if not ok then
				local why = if type(result) == "table" and result.message then result.message else tostring(result)
				store.off = true
				table.insert(
					h.Problems,
					"h7/store_off: store " .. name .. " version " .. from .. " did not migrate, so it is off: " .. why
				)
				return false
			end
			store.data = result
			store.version = from + 1
			return true
		end

		-- Bring a store up to the declared version. A missing step turns
		-- the store off rather than serve old data as current.
		local function upgrade(name)
			local steps = inst.migrations[name] or {}
			local store = h:_store(name)
			local current = storeDecl(name).version or 1
			while not store.off and store.version < current do
				local fn = steps[store.version]
				if not fn then
					store.off = true
					table.insert(
						h.Problems,
						"h7/store_off: store "
							.. name
							.. " has no Migrate step from version "
							.. store.version
							.. ", so it is off"
					)
					return
				end
				if not step(name, store.version, fn) then
					return
				end
			end
		end

		function inst.upgrade()
			local names = {}
			for name in inst.migrations do
				table.insert(names, name)
			end
			table.sort(names)
			for _, name in names do
				upgrade(name)
			end
		end

		-- A store's data: key -> value, or for a folder or thread store
		-- target -> key -> value. A record keeps target -> value. `target`
		-- is what For was given, looked up on each call as the host does,
		-- so a Session's store finds its chat once the agent starts.
		local NO_CHAT = "the thread has no chat yet: its agent has not started"
		local function keyed(name, record, target)
			local decl = storeDecl(name)
			local scoped = decl.scope == "folder" or decl.scope == "thread"
			-- The data a call works on, or nil for a thread with no chat yet.
			local function data(write: boolean?)
				if not record and scoped and target == nil then
					error("h7/bad_argument: " .. name .. " is a " .. decl.scope .. " store: narrow it with For first", 3)
				end
				upgrade(name)
				local all = h:_store(name).data
				if record or not scoped then
					return all
				end
				local at = recordKey(decl, target)
				if at == nil then
					return nil
				end
				if write and all[at] == nil then
					all[at] = {}
				end
				return all[at] or {}
			end
			-- The key a call names, or nil for a thread with no chat yet.
			local function key(k): string?
				return if record then recordKey(decl, k) else tostring(k)
			end
			local function off()
				return h:_store(name).off
			end
			local function offError()
				return h7error("h7/store_off", name .. " is off: its migration failed")
			end
			local s = {}
			function s.Get(_self, k)
				local where = data()
				if off() or where == nil or key(k) == nil then
					return nil
				end
				return copy(where[key(k)])
			end
			function s.Set(_self, k, value)
				local where = data()
				if off() then
					return false, offError()
				end
				if where == nil or key(k) == nil then
					return false, h7error("h7/store_no_chat", NO_CHAT)
				end
				local problem = schemaProblem(decl.schema, value, "value")
				if problem then
					return false, h7error("h7/store_schema", name .. ": " .. problem)
				end
				data(true)[key(k)] = copy(value)
				refresh(h)
				return true
			end
			function s.Update(self, k, fn)
				local where = data()
				if off() then
					return false, offError()
				end
				if where == nil or key(k) == nil then
					return false, h7error("h7/store_no_chat", NO_CHAT)
				end
				local new = fn(self:Get(k))
				if new == nil then
					self:Remove(k)
					return true
				end
				return self:Set(k, new)
			end
			function s.Remove(_self, k)
				local where = data()
				if off() or where == nil or key(k) == nil then
					return
				end
				where[key(k)] = nil
				if not record and scoped and next(where) == nil then
					h:_store(name).data[recordKey(decl, target) :: string] = nil
				end
				refresh(h)
			end
			function s.Watch(self, k)
				return watched(h, inst, function()
					return self:Get(k)
				end)
			end
			if not record then
				function s.Keys(_self, prefix)
					local keys = {}
					local where = data()
					if off() or where == nil then
						return keys
					end
					for k in where do
						if not prefix or string.sub(k, 1, #prefix) == prefix then
							table.insert(keys, k)
						end
					end
					table.sort(keys)
					return keys
				end
				function s.For(_self, to)
					if not scoped then
						error("h7/bad_argument: " .. name .. " is a global store: it has no For", 2)
					end
					if target ~= nil then
						error("h7/bad_argument: " .. name .. " is narrowed already", 2)
					end
					if decl.scope == "thread" and type(to) == "table" and to.ChatId == nil then
						error("h7/bad_argument: a thread store takes a Session or a chat id", 2)
					end
					return keyed(name, false, to)
				end
			end
			return s
		end
		return setmetatable({
			GetStore = function(_self, name)
				if storeDecl(name).record then
					error("h7/bad_argument: store " .. name .. " is a record store: use GetRecord", 2)
				end
				return keyed(name, false, nil)
			end,
			GetRecord = function(_self, name)
				if not storeDecl(name).record then
					error("h7/bad_argument: store " .. name .. " is not a record store: use GetStore", 2)
				end
				return keyed(name, true, nil)
			end,
			-- Recorded only: the steps run in version order on the store's
			-- first read, or when Start ends.
			Migrate = function(_self, name, from, fn)
				local version = storeDecl(name).version or 1
				assert(type(fn) == "function", "Migrate needs a function")
				-- The host's checks: a whole version from 0 below the
				-- declared one, once per version.
				if type(from) ~= "number" or from < 0 or from % 1 ~= 0 or from >= version then
					error(
						"h7/bad_argument: "
							.. name
							.. " is at version "
							.. version
							.. ": a migration starts from 0 to "
							.. math.max(version - 1, 0),
						2
					)
				end
				inst.migrations[name] = inst.migrations[name] or {}
				if inst.migrations[name][from] ~= nil then
					error("h7/bad_argument: " .. name .. " has a migration from version " .. from .. " already", 2)
				end
				inst.migrations[name][from] = fn
			end,
			Usage = function(_self)
				return { Bytes = 0, Quota = 0 }
			end,
		}, {
			__index = function(_, key)
				return missing("Storage", key)
			end,
		})
	end

	function build.Tasks()
		-- As H7 does: ms is clamped to [min, a day]; only a non-number
		-- (or NaN, or an infinity) is refused.
		local function waitMs(method: string, ms, min: number, level: number): number
			if type(ms) ~= "number" or ms ~= ms or ms == math.huge or ms == -math.huge then
				error("h7/bad_argument: Tasks:" .. method .. ": ms is a number", level + 1)
			end
			return math.max(math.floor(math.clamp(ms, 0, MAX_DELAY_MS)), min)
		end
		-- This instance's live timers (Delay, Every, a pending Debounce),
		-- its pending sleeps, and its Spawns not yet ended.
		local timers, sleeps, spawns = {}, {}, {}
		local function live(list)
			local n = 0
			for i = #list, 1, -1 do
				if list[i].live then
					n += 1
				else
					table.remove(list, i)
				end
			end
			return n
		end
		local function timer(method: string, ms, fn, every: boolean)
			ms = waitMs(method, ms, if every then MIN_EVERY_MS else 0, 3)
			assert(type(fn) == "function", "a timer needs a function")
			if live(timers) >= MAX_TIMERS then
				error("h7/too_many: Tasks:" .. method .. ": a plugin holds at most " .. MAX_TIMERS .. " timers; Remove one first", 3)
			end
			local t = sched.timer(ms, fn, every, inst)
			table.insert(timers, t)
			return {
				Remove = function(_self)
					t.live = false
				end,
				Next = function(_self)
					return if t.live then t.due else nil
				end,
			}
		end
		-- A Spawn's error as H7 hands it to the future: a table with a
		-- code as raised; else the code the text starts with (or
		-- h7/task_failed) and the text after it.
		local function taskError(value)
			if type(value) == "table" and type(value.code) == "string" then
				return value
			end
			local text = tostring(value)
			local head, rest = string.match(text, "^([^:]*):(.*)$")
			local code = string.match(head or text, "^%s*([%l%d%-]+/[%l%d_]+)%s*$")
			if code then
				return h7error(code, string.match(rest or "", "^%s*(.-)$"))
			end
			return h7error("h7/task_failed", text)
		end
		return setmetatable({
			Delay = function(_self, ms, fn)
				return timer("Delay", ms, fn, false)
			end,
			Every = function(_self, ms, fn)
				return timer("Every", ms, fn, true)
			end,
			Spawn = function(_self, fn)
				assert(type(fn) == "function", "Spawn needs a function")
				if live(spawns) >= MAX_TASKS then
					error("h7/too_many: Tasks:Spawn: a plugin runs at most " .. MAX_TASKS .. " tasks at once", 2)
				end
				local f = newFuture(sched)
				local spawn = { future = f, live = true }
				function spawn.ended()
					spawn.live = false
				end
				table.insert(spawns, spawn)
				local co = sched.spawn(function()
					local ok, value = pcall(fn)
					spawn.ended()
					if f._state ~= "pending" then
						return
					end
					if ok then
						f:_settle(value, nil)
					else
						f:_settle(nil, taskError(value))
						table.insert(sched.failures, f)
					end
				end)
				sched.spawns[co] = spawn
				f._task = co
				return f
			end,
			Sleep = function(_self, ms)
				ms = waitMs("Sleep", ms, 0, 2)
				if live(sleeps) >= MAX_SLEEPS then
					error("h7/too_many: Tasks:Sleep: a plugin has at most " .. MAX_SLEEPS .. " sleeps pending", 2)
				end
				local f = newFuture(sched)
				local t
				t = sched.timer(ms, function()
					t.live = false
					f:_settle(nil, nil)
				end, false, inst)
				table.insert(sleeps, t)
				f._timer = t
				return f
			end,
			Debounce = function(_self, ms, fn)
				ms = waitMs("Debounce", ms, 0, 2)
				local last
				return function()
					if last then
						last.live = false
					end
					if live(timers) >= MAX_TIMERS then
						error("h7/too_many: Tasks:Debounce: a plugin holds at most " .. MAX_TIMERS .. " timers", 2)
					end
					last = sched.timer(ms, fn, false, inst)
					table.insert(timers, last)
				end
			end,
			Now = function(_self)
				return sched.now
			end,
		}, {
			__index = function(_, key)
				return missing("Tasks", key)
			end,
		})
	end

	function build.Log()
		-- The real host's rules (server/h7-server/src/services/log.rs):
		-- a line's message is a string and its fields a JSON object, or
		-- the call raises h7/bad_argument, as in H7.
		local function isJson(v, depth): boolean
			local t = type(v)
			if t == "string" or t == "number" or t == "boolean" then
				return true
			end
			if t ~= "table" or depth > 64 then
				return false
			end
			if tostring(v) == "null" then
				return true
			end
			local strings, ints = false, false
			for k, item in v do
				if type(k) == "string" then
					strings = true
				elseif type(k) == "number" and k >= 1 and k % 1 == 0 then
					ints = true
				else
					return false
				end
				if not isJson(item, depth + 1) then
					return false
				end
			end
			return not (strings and ints)
		end
		local function line(level)
			return function(_self, message, fields)
				if type(message) ~= "string" and type(message) ~= "number" then
					error("h7/bad_argument: message is a string, not a " .. typeof(message), 2)
				end
				if fields ~= nil then
					if type(fields) ~= "table" then
						error("h7/bad_argument: not a JSON object: fields is a " .. typeof(fields), 2)
					end
					for k, v in fields do
						if type(k) ~= "string" then
							error("h7/bad_argument: not a JSON object: key " .. tostring(k) .. " is not a string", 2)
						end
						if not isJson(v, 1) then
							error(
								"h7/bad_argument: not a JSON object: field "
									.. k
									.. " is a "
									.. typeof(v)
									.. " (log tostring(value) instead)",
								2
							)
						end
					end
				end
				local text = level .. ": " .. tostring(message)
				if fields then
					local keys = {}
					for k in fields do
						table.insert(keys, k)
					end
					table.sort(keys)
					for _, k in keys do
						text ..= " " .. k .. "=" .. tostring(fields[k])
					end
				end
				table.insert(h.Logs, text)
			end
		end
		-- A problem's text: one line (whitespace collapsed), at most 300
		-- characters.
		local function oneLine(text: string): string
			local words = {}
			for word in string.gmatch(text, "%S+") do
				table.insert(words, word)
			end
			local joined = table.concat(words, " ")
			if utf8.len(joined) and utf8.len(joined) > 300 then
				joined = string.sub(joined, 1, utf8.offset(joined, 301) - 1)
			end
			return joined
		end
		-- template with each {name} filled from vars when that is a string,
		-- number or boolean; anything else stays as written.
		local function fill(template: string, vars): string
			return (
				string.gsub(template, "{([^}]*)}", function(name)
					local v = vars[name]
					if type(v) == "string" or type(v) == "number" or type(v) == "boolean" then
						return tostring(v)
					end
					return "{" .. name .. "}"
				end)
			)
		end
		-- vars as the real host reads them: strings, numbers and booleans
		-- kept, anything else as its tostring text, a plain table left out.
		local function varsMap(vars)
			if vars == nil then
				return {}
			end
			if type(vars) ~= "table" then
				error("h7/bad_argument: vars is a table, not a " .. typeof(vars), 4)
			end
			local out = {}
			for k, v in vars do
				if type(k) ~= "string" then
					error("h7/bad_argument: vars is a table of names to values", 4)
				end
				local t = type(v)
				if t == "string" or t == "number" or t == "boolean" then
					out[k] = v
				elseif t == "table" and not (getmetatable(v) and getmetatable(v).__tostring) then
					continue
				else
					local ok, text = pcall(tostring, v)
					if ok then
						out[k] = text
					end
				end
			end
			return out
		end
		local function problem(code, vars)
			if type(code) ~= "string" then
				error("h7/bad_argument: code is a string, not a " .. typeof(code), 3)
			end
			local own = code
			local slash = string.find(code, "/", 1, true)
			if slash then
				if string.sub(code, 1, slash - 1) ~= PLUGIN then
					error(
						"h7/bad_argument: code "
							.. string.format("%q", code)
							.. ' belongs to another plugin; use one of your own, such as "not_found"',
						3
					)
				end
				own = string.sub(code, slash + 1)
			end
			if own == "" or string.find(own, "[^a-z0-9_]") then
				error("h7/bad_argument: code " .. string.format("%q", code) .. " must be lowercase letters, digits and _", 3)
			end
			local map = varsMap(vars)
			local full = PLUGIN .. "/" .. own
			local decl = (manifest.errors or {})[own]
			local message
			if type(map.message) == "string" then
				-- The plugin's own words for this time win over the manifest's.
				message = oneLine(map.message)
			elseif decl and decl.message and decl.message ~= "" then
				message = oneLine(fill(decl.message, map))
			else
				message = full
			end
			-- An undeclared code still shows in H7 (as a warning), so it is
			-- recorded here too, not refused.
			local err = h7error(full, message, vars)
			table.insert(h.Problems, full .. ": " .. message)
			return err
		end
		return setmetatable({
			Info = line("info"),
			Warn = line("warn"),
			Error = line("error"),
			Problem = function(_self, code, vars)
				return problem(code, vars)
			end,
			-- As in H7, the raised error is a string that starts with the
			-- code: "<plugin>/<code>: <message>".
			Fail = function(_self, code, vars)
				local err = problem(code, vars)
				error(err.code .. ": " .. err.message, 2)
			end,
		}, {
			__index = function(_, key)
				return missing("Log", key)
			end,
		})
	end

	function build.Notify()
		return setmetatable({
			Send = function(_self, note)
				-- The thread a click opens is a handle: kept, not copied.
				local kept = table.clone(note)
				kept.Session = nil
				kept = copy(kept)
				kept.Session = note.Session
				table.insert(h.Notes, kept)
				return true
			end,
		}, {
			__index = function(_, key)
				return missing("Notify", key)
			end,
		})
	end

	-- Whether plugin.toml declares `scope` of `service`, or a scope that
	-- implies it.
	function granted(service: string, scope: string): boolean
		for key, decl in manifest.services or {} do
			if string.lower(key) == service and type(decl) == "table" then
				for _, s in decl.scopes or {} do
					if s == scope or IMPLIES[service .. "." .. s] == scope then
						return true
					end
				end
			end
		end
		return false
	end

	-- The programs plugin.toml lists under [services] exec, and only those.
	local function listed(service, field)
		for key, decl in manifest.services or {} do
			if string.lower(key) == service and type(decl) == "table" then
				return decl[field] or {}
			end
		end
		return {}
	end

	function build.Exec()
		local programs = listed("exec", "programs")
		local function allowed(program)
			return table.find(programs, program) ~= nil
		end
		-- PATH, PATHEXT and the loader's variables: refused, as in
		-- h7-server's exec.rs (any case: tests run on every system).
		local function refused(name: string)
			local upper = string.upper(name)
			return upper == "PATH" or upper == "PATHEXT" or string.sub(upper, 1, 3) == "LD_" or string.sub(upper, 1, 5) == "DYLD_"
		end
		-- The stub for program and args, newest first.
		local function stubbed(program, args)
			for i = #h.Exec._stubs, 1, -1 do
				local stub = h.Exec._stubs[i]
				if stub.program == program and (stub.args == nil or h._equal(stub.args, args or {})) then
					return stub
				end
			end
			return nil
		end
		return setmetatable({
			-- Checks the spec as h7-server's system.rs run_spec and ExecHost::run do.
			Run = function(_self, spec)
				if type(spec) ~= "table" then
					error("h7/bad_argument: Exec:Run takes a RunSpec table", 2)
				end
				if type(spec.Program) ~= "string" then
					error("h7/bad_argument: RunSpec.Program is the program's name", 2)
				end
				if spec.Session ~= nil and type(spec.Session) ~= "table" then
					error("h7/bad_argument: RunSpec.Session is an open thread's Session", 2)
				end
				if #programs == 0 then
					error("h7/exec_denied: the plugin declares no programs: add exec = { programs = [...] } to [services]", 2)
				end
				-- The thread is a handle: kept as it is, not copied.
				local call = table.clone(spec)
				call.Session = nil
				call = copy(call)
				call.Session = spec.Session
				table.insert(h.Exec.Calls, call)
				if not allowed(spec.Program) then
					return failed(sched, "h7/exec_denied", tostring(spec.Program) .. " is not in plugin.toml's exec programs")
				end
				for name, value in spec.Env or {} do
					if type(name) ~= "string" or name == "" or string.find(name, "=", 1, true) or type(value) ~= "string" then
						return failed(sched, "h7/bad_argument", "Env " .. tostring(name) .. " is not a variable")
					end
					if refused(name) then
						return failed(sched, "h7/exec_denied", "Env " .. name .. ": a plugin may not set PATH, PATHEXT or the loader's variables")
					end
				end
				if spec.TimeoutMs ~= nil and not (type(spec.TimeoutMs) == "number" and spec.TimeoutMs > 0) then
					return failed(sched, "h7/bad_argument", "TimeoutMs is a number of milliseconds above 0")
				end
				if spec.Cwd ~= nil and type(spec.Cwd) ~= "string" then
					return failed(sched, "h7/bad_argument", "Cwd is a folder")
				end
				local stub = stubbed(spec.Program, spec.Args)
				if stub == nil then
					return failed(sched, "h7/exec_not_found", "no Exec stub for " .. tostring(spec.Program))
				end
				-- A function answers each call from its spec.
				local result = stub.result
				if type(result) == "function" then
					result = result(copy(spec))
				end
				if type(result) == "table" and result.code ~= nil and result.Code == nil then
					return failed(sched, result.code, tostring(result.message))
				end
				return future(copy(result))
			end,
			-- True for a stubbed program whose stub is not h7/exec_not_found.
			Has = function(_self, program)
				if not allowed(program) then
					return false
				end
				for i = #h.Exec._stubs, 1, -1 do
					local stub = h.Exec._stubs[i]
					if stub.program == program then
						local result = stub.result
						return not (type(result) == "table" and result.code == "h7/exec_not_found")
					end
				end
				return false
			end,
		}, {
			__index = function(_, key)
				return missing("Exec", key)
			end,
		})
	end

	-- One connection per Connect; h.Presence holds what the providers
	-- show. A connection's Set and Clear do nothing once it is removed.
	-- Presence as services/presence.rs hosts it: Connect checks its options,
	-- each plugin holds one slot (a new Connect retires the older
	-- connection, which then does nothing), and Set checks the Activity.
	-- The 4 s gap between updates and latest-set-wins between plugins are
	-- left out: h.Presence shows what this plugin set, at once.
	function build.Presence()
		local providers = listed("presence", "providers")
		local FIELDS = { "Details", "State", "Start", "LargeImage", "LargeText", "SmallImage", "SmallText" }
		local function bad(message: string)
			error(h7error("h7/bad_argument", message), 3)
		end
		local function activityOf(activity)
			if type(activity) ~= "table" then
				bad("Presence: Set takes an Activity table")
			end
			for key in activity do
				if type(key) ~= "string" or not table.find(FIELDS, key) then
					bad("Presence: Activity has no field " .. tostring(key) .. " (it has " .. table.concat(FIELDS, ", ") .. ")")
				end
			end
			local start = activity.Start
			if start ~= nil and (type(start) ~= "number" or start ~= start or start < 0 or start >= 1e15) then
				bad("Presence: Activity.Start is Unix seconds, a number of 0 or more")
			end
			for _, field in FIELDS do
				local v = activity[field]
				if field ~= "Start" and v ~= nil and type(v) ~= "string" then
					bad("Presence: Activity." .. field .. " must be a string, not a " .. type(v))
				end
			end
			return copy(activity)
		end
		return setmetatable({
			Connect = function(_self, opts)
				if type(opts) ~= "table" then
					bad("Presence:Connect takes { Provider, AppId }")
				end
				if type(opts.Provider) ~= "string" then
					bad("Presence:Connect: Provider is a string")
				end
				if opts.Provider ~= "discord" then
					bad(string.format('Presence:Connect: no provider "%s" (there is discord)', opts.Provider))
				end
				if not table.find(providers, opts.Provider) then
					error(
						h7error(
							"h7/scope_denied",
							PLUGIN
								.. " may not show presence on "
								.. opts.Provider
								.. ": add it to providers under [services] presence in plugin.toml"
						),
						2
					)
				end
				if opts.AppId ~= nil and type(opts.AppId) ~= "string" then
					bad("Presence:Connect: AppId is a string")
				end
				local p = h.Presence
				table.insert(p.Connects, { Provider = opts.Provider, AppId = opts.AppId })
				local conn = {}
				-- This connection takes the plugin's slot, empty: the older one
				-- is retired and what it set no longer shows.
				p._slot = conn
				p.Activity = nil
				local function holds()
					return p._slot == conn
				end
				conn.Status = p._status
				function conn.Set(_c, activity)
					local checked = activityOf(activity)
					if holds() then
						p.Activity = checked
						table.insert(p.Sent, copy(checked))
					end
				end
				function conn.Clear(_c)
					if holds() then
						p.Activity = nil
						table.insert(p.Sent, "clear")
					end
				end
				function conn.Remove(_c)
					if holds() then
						p._slot = nil
						p.Activity = nil
					end
				end
				-- Read-only, with only Set, Clear, Remove and Status, as in H7.
				table.freeze(conn)
				return conn
			end,
		}, {
			__index = function(_, key)
				return missing("Presence", key)
			end,
		})
	end

	function build.Net()
		local hosts = listed("net", "hosts")
		-- `host` and port of `host:port`, `[v6]:port` or a bare host; the
		-- port defaults by scheme. Mirrors split_port in h7-server's net.rs.
		local function split(rest, scheme)
			local host, port
			if string.sub(rest, 1, 1) == "[" then
				host, port = string.match(rest, "^(%[[^%]]*%]):?(%d*)$")
			else
				host, port = string.match(rest, "^(.-):(%d*)$")
			end
			host, port = host or rest, port or ""
			host = string.gsub(host, "%.+$", "")
			local default = if scheme == "http" then 80 elseif scheme == "https" then 443 else nil
			return host, if port == "" then default else tonumber(port)
		end
		-- The scheme, host, port and IP-ness a URL reaches, read as H7's URL
		-- parser does: the host is after any user part, without trailing dots.
		local function target(url)
			local scheme, authority = string.match(tostring(url), "^(%a[%w+.-]*)://([^/?#\\]*)")
			if not scheme then
				return nil
			end
			scheme = string.lower(scheme)
			local host, port = split(string.lower(string.match(authority, "[^@]*$")), scheme)
			if host == "" or port == nil then
				return nil
			end
			local ip = string.sub(host, 1, 1) == "[" or string.find(host, "^%d+$") ~= nil or string.find(host, "%.%d+$") ~= nil
			return { scheme = scheme, host = host, port = port, ip = ip }
		end
		-- As covers() in h7-server's net.rs: a full origin (scheme://host:port)
		-- reaches only that origin, a bare host is https on 443, and
		-- "*.example.com" any https subdomain; neither of the last two an IP.
		local function covers(entry, t)
			entry = string.lower((string.gsub(entry, "^%s*(.-)%s*$", "%1")))
			local scheme, rest = string.match(entry, "^(%a+)://(.-)/?$")
			if scheme then
				local host, port = split(rest, scheme)
				return scheme == t.scheme and host == t.host and port == t.port
			end
			if t.scheme ~= "https" or t.port ~= 443 or t.ip then
				return false
			end
			entry = string.gsub(entry, "%.+$", "")
			if string.sub(entry, 1, 2) == "*." then
				local domain = string.sub(entry, 2)
				return #t.host > #domain and string.sub(t.host, -#domain) == domain
			end
			return t.host == entry
		end
		local function allowed(url)
			local t = target(url)
			if not t then
				return false
			end
			for _, entry in hosts do
				if covers(entry, t) then
					return true
				end
			end
			return false
		end
		-- As the real glue (h7-server plugins_v2/data.rs and services/net.rs):
		-- a wrong Url, Method, Headers or Body is thrown; a wrong TimeoutMs
		-- or MaxBytes fails the Future. Both are h7/bad_argument.
		local METHODS = { GET = true, POST = true, PUT = true, PATCH = true, DELETE = true, HEAD = true }
		local function bad(message)
			error("h7/bad_argument: " .. message, 4)
		end
		local function positive(n, least)
			return type(n) == "number" and n == n and n ~= math.huge and n >= least
		end
		local function request(req)
			if type(req) ~= "table" then
				bad("Net:Request takes a Request table")
			end
			if type(req.Url) ~= "string" then
				bad("Request.Url is a string")
			end
			local method = req.Method or "GET"
			if not METHODS[method] then
				bad("Method is GET, POST, PUT, PATCH, DELETE or HEAD, not " .. tostring(method))
			end
			if req.Headers ~= nil then
				if type(req.Headers) ~= "table" then
					bad("Headers is a table of strings")
				end
				for name, value in req.Headers do
					if type(name) ~= "string" or (type(value) ~= "string" and SECRETS[value] == nil) then
						bad("header " .. tostring(name) .. " is a string or a Secret")
					end
				end
			end
			if req.Body ~= nil and type(req.Body) ~= "string" and type(req.Body) ~= "table" then
				bad("Body is a string or a table")
			end
			table.insert(h.Net.Calls, copy(req))
			-- A Secret goes only from its plugin, from a setting that lists
			-- hosts and is set (services/net.rs header), by header name.
			local secrets = {}
			for name, value in req.Headers or {} do
				if SECRETS[value] then
					table.insert(secrets, { name = name, info = SECRETS[value] })
				end
			end
			table.sort(secrets, function(a, b)
				return a.name < b.name
			end)
			for _, sec in secrets do
				local info = sec.info
				local why = nil
				if info.owner ~= PLUGIN then
					why = "the secret is the " .. info.owner .. " plugin's"
				elseif #info.hosts == 0 then
					why = "the setting " .. info.key .. " lists no hosts, so its value is never sent"
				elseif h._secrets[info.key] == nil then
					why = "the secret " .. info.key .. " is not set"
				end
				if why then
					return failed(sched, "h7/bad_argument", "header " .. sec.name .. ": " .. why)
				end
			end
			if req.TimeoutMs ~= nil and not (positive(req.TimeoutMs, 0) and req.TimeoutMs > 0) then
				return failed(sched, "h7/bad_argument", "TimeoutMs is a number of milliseconds above 0, not " .. tostring(req.TimeoutMs))
			end
			if req.MaxBytes ~= nil and not positive(req.MaxBytes, 1) then
				return failed(sched, "h7/bad_argument", "MaxBytes is a number of bytes, at least 1, not " .. tostring(req.MaxBytes))
			end
			if not allowed(req.Url) then
				return failed(sched, "h7/net_host_denied", tostring(req.Url) .. " is not on a host plugin.toml's net hosts list")
			end
			-- net.rs fetch_by: a Secret only to the hosts its setting lists.
			local t = target(req.Url)
			for _, sec in secrets do
				local reaches = false
				for _, entry in sec.info.hosts do
					reaches = reaches or covers(entry, t)
				end
				if not reaches then
					return failed(
						sched,
						"h7/perm_denied",
						"the secret in the " .. sec.name .. " header may not go to " .. t.scheme .. "://" .. t.host .. ":" .. t.port
					)
				end
			end
			local stub = h.Net._stubs[method .. " " .. req.Url] or h.Net._stubs["* " .. req.Url]
			if not stub then
				return failed(sched, "h7/net_failed", "no Net stub for " .. method .. " " .. req.Url)
			end
			if type(stub.code) == "string" and stub.Status == nil then
				return failed(sched, stub.code, tostring(stub.message or stub.code))
			end
			local body = if method == "HEAD" then "" else stub.Body or ""
			local most = math.min(req.MaxBytes or 8 * 1024 * 1024, 32 * 1024 * 1024)
			if #body > most then
				return failed(sched, "h7/net_too_large", "the response is over " .. math.floor(most) .. " bytes")
			end
			local headers = {}
			for name, value in stub.Headers or {} do
				headers[string.lower(name)] = value
			end
			return future({
				Status = stub.Status,
				Headers = headers,
				Body = body,
				Url = stub.Url or req.Url,
				Json = function(self)
					local ok, value = pcall(native.json, self.Body)
					if ok then
						return value, nil
					end
					return nil, h7error("h7/json", tostring(value))
				end,
			})
		end
		return setmetatable({
			Request = function(_self, req)
				return request(req)
			end,
			Get = function(_self, url, headers)
				return request({ Url = url, Method = "GET", Headers = headers })
			end,
			Post = function(_self, url, body, headers)
				return request({ Url = url, Method = "POST", Body = body, Headers = headers })
			end,
		}, {
			__index = function(_, key)
				return missing("Net", key)
			end,
		})
	end

	function build.Git()
		return setmetatable({
			Watch = function(_self, folder)
				return watched(h, inst, function()
					return visibleStatus(h, folder)
				end)
			end,
			Status = function(_self, folder)
				return future(visibleStatus(h, folder))
			end,
			Worktrees = function(_self, folder)
				if not inWorkspace(h, folder) then
					return failed(sched, "h7/git_denied", tostring(folder) .. " is outside $workspace")
				end
				local trees = worktreesOf(h, folder)
				if not trees then
					return failed(sched, "h7/git_failed", tostring(folder) .. " is not in a git repository")
				end
				return future(copy(trees))
			end,
			AddWorktree = function(_self, folder, branch, path, from)
				return gitWrite(h, "AddWorktree", "add " .. folder .. " " .. branch .. " " .. path .. (if from then " " .. from else ""), function(trees)
					if not inWorktreeRoot(h, trees, path) then
						return nil, h7error("h7/git_denied", path .. " is not in a worktree root")
					end
					for _, t in trees do
						if keyOf(t.Path) == keyOf(path) then
							return nil, h7error("h7/git_failed", path .. " already exists")
						elseif t.Branch == branch then
							return nil, h7error("h7/git_failed", branch .. " is already checked out at " .. t.Path)
						end
					end
					local t = {
						Path = path,
						Branch = branch,
						Head = "0000000000",
						Main = false,
						Locked = false,
						Prunable = false,
						Changed = 0,
						Dirty = false,
						Ahead = 0,
						Behind = 0,
					}
					table.insert(trees, t)
					return copy(t)
				end, folder)
			end,
			RemoveWorktree = function(_self, folder, path)
				return gitWrite(h, "RemoveWorktree", "remove " .. folder .. " " .. path, function(trees)
					if not inWorktreeRoot(h, trees, path) then
						return nil, h7error("h7/git_denied", path .. " is not in a worktree root")
					end
					for i, t in trees do
						if keyOf(t.Path) == keyOf(path) then
							if t.Main then
								return nil, h7error("h7/git_denied", "cannot remove the main worktree")
							elseif t.Dirty then
								return nil, h7error("h7/git_dirty", path .. " has changes or untracked files")
							end
							table.remove(trees, i)
							return true
						end
					end
					return nil, h7error("h7/git_failed", path .. " is not a worktree")
				end, folder)
			end,
			PruneWorktrees = function(_self, folder)
				local where = if type(folder) == "table" then folder.Cwd else folder
				return gitWrite(h, "PruneWorktrees", "prune " .. where, function(trees)
					for i = #trees, 1, -1 do
						if trees[i].Prunable then
							table.remove(trees, i)
						end
					end
					return true
				end, where)
			end,
			DeleteBranch = function(_self, folder, branch, force)
				return gitWrite(h, "DeleteBranch", "delete " .. folder .. " " .. branch .. (if force then " force" else ""), function()
					return true
				end, folder)
			end,
			Fetch = function(_self, folder, remote)
				return gitWrite(h, "Fetch", "fetch " .. folder .. (if remote then " " .. remote else ""), function()
					return true
				end, folder)
			end,
		}, {
			__index = function(_, key)
				return missing("Git", key)
			end,
		})
	end

	-- Prompt: chips on a fake session (FakeSession.Chips); Send takes the
	-- ones not Sticky, as H7 does.
	local MAX_CHIPS = 8
	local MAX_BODY = 64 * 1024
	function build.Prompt()
		return setmetatable({
			Attach = function(_self, session, block)
				if type(session) ~= "table" or session.Chips == nil then
					error("h7/bad_argument: Prompt:Attach needs a session", 2)
				end
				if type(block) ~= "table" or type(block.Title) ~= "string" or type(block.Body) ~= "string" then
					error("h7/bad_argument: Prompt:Attach takes { Title = ..., Body = ... }", 2)
				end
				if #session.Chips >= MAX_CHIPS or #block.Body > MAX_BODY then
					return nil, h7error("h7/prompt_full", "at most 8 chips per thread and 64 KiB per body")
				end
				local entry = {
					Title = block.Title,
					Body = block.Body,
					Kind = block.Kind or "text",
					Sticky = block.Sticky == true,
					Plugin = PLUGIN,
				}
				local chip = handle(removeFrom(session.Chips, entry))
				chip.Dismissed = newSignal(sched)
				chip.Sent = newSignal(sched)
				session._chips[entry] = chip
				table.insert(session.Chips, entry)
				return chip, nil
			end,
			Chips = function(_self, session)
				return derived(sched, function()
					local out = {}
					for _, c in session.Chips do
						table.insert(out, { Plugin = c.Plugin, Title = c.Title, Sticky = c.Sticky })
					end
					return out
				end)
			end,
		}, {
			__index = function(_, key)
				return missing("Prompt", key)
			end,
		})
	end

	-- The manage half of Plugins: the plugins h.Plugins:Set lists, the
	-- registry h.Plugins:SetRegistry gives, and Jobs h.Plugins:Step moves on.
	-- Plugins:Get gives what h:Provide stood in with, as Export's would
	-- reach the caller: functions return Futures, live values stay live
	-- (the runtime mirrors them), data is copied. Export keeps the
	-- plugin's exports for h:Exported.
	function build.Plugins()
		local mock = h.Plugins
		local function call(line: string)
			table.insert(mock.Calls, line)
		end
		local function job(verb: string, name: string)
			local j = {
				Name = name,
				Step = state(sched, "fetching"),
				Error = state(sched, nil),
				Done = newFuture(sched),
				_verb = verb,
			}
			table.insert(mock._jobs, j)
			return j
		end
		return withSignals("Plugins", {
			-- Export keeps the plugin's exports for h:Exported.
			Export = function(_self, api)
				assert(type(api) == "table", "Export needs a table")
				h._exported = api
			end,
			Get = function(_self, name)
				local deps = manifest.dependencies
				if type(deps) ~= "table" or deps[name] == nil then
					error("h7/dependency_undeclared: " .. tostring(name) .. " is not in plugin.toml [dependencies]", 2)
				end
				local api = h._provided[name]
				if api == nil then
					return nil
				end
				local out = {}
				for key, v in api do
					if type(v) == "function" then
						out[key] = function(...)
							return future(copy(v(...)))
						end
					elseif isValue(v) then
						out[key] = v
					else
						out[key] = copy(v)
					end
				end
				return out
			end,
			All = watched(h, inst, function()
				return copy(h._plugins)
			end),
			Registry = function(_self)
				local r = h._registry
				if mock._held then
					-- Answered on HoldRegistry(false), with the registry as it is now.
					local f = newFuture(sched)
					local answer = if r.code ~= nil then nil else copy(r)
					local err = if r.code ~= nil then h7error(r.code, r.message or r.code) else nil
					table.insert(mock._waiting, function()
						f:_settle(answer, err)
					end)
					return f
				end
				if r.code ~= nil then
					return failed(sched, r.code, r.message or r.code)
				end
				return future(copy(r))
			end,
			Enable = function(_self, name, on)
				call("Enable " .. tostring(name) .. " " .. tostring(on))
				for _, p in h._plugins do
					if p.Name == name then
						p.State = if on then "loaded" else "disabled"
					end
				end
				refresh(h)
			end,
			Install = function(_self, name)
				call("Install " .. tostring(name))
				return job("Install", name)
			end,
			Update = function(_self, name)
				if name == nil then
					call("Update")
					local jobs = {}
					for _, e in if h._registry.code == nil then h._registry else {} do
						if e.Installed ~= nil and newer(e.Version, e.Installed) then
							table.insert(jobs, job("Update", e.Name))
						end
					end
					return jobs
				end
				call("Update " .. tostring(name))
				return job("Update", name)
			end,
			Remove = function(_self, name)
				call("Remove " .. tostring(name))
				return job("Remove", name)
			end,
			Reload = function(_self, name)
				call("Reload " .. tostring(name))
				return future(true)
			end,
			Detail = function(_self, name, version)
				call("Detail " .. tostring(name) .. (if version ~= nil then " " .. tostring(version) else ""))
				local d = h._details[name]
				if d == nil then
					return failed(sched, "h7/plugin_unknown", "no detail for " .. tostring(name) .. " (h.Plugins:SetDetail)")
				elseif d.code ~= nil and d.Name == nil then
					return failed(sched, d.code, d.message or d.code)
				end
				return future(copy(d))
			end,
			Health = function(_self, name)
				call("Health " .. tostring(name))
				local checks = h._health[name] or {}
				if mock._healthHeld then
					-- Answered on HoldHealth(false), with the checks as they are now.
					local f = newFuture(sched)
					local answer = if checks.code ~= nil then nil else copy(checks)
					local err = if checks.code ~= nil then h7error(checks.code, checks.message or checks.code) else nil
					table.insert(mock._healthWaiting, function()
						f:_settle(answer, err)
					end)
					return f
				end
				if checks.code ~= nil then
					return failed(sched, checks.code, checks.message or checks.code)
				end
				return future(copy(checks))
			end,
			Costs = function(_self)
				return watched(h, inst, function()
					return copy(h._costs)
				end)
			end,
			Log = function(_self, query)
				query = query or {}
				return watched(h, inst, function()
					local out = {}
					for _, line in h._log do
						if
							(query.Plugin == nil or line.Plugin == query.Plugin)
							and (query.Level == nil or line.Level == query.Level)
						then
							table.insert(out, copy(line))
						end
					end
					table.sort(out, function(a, b)
						if a.AtMs ~= b.AtMs then
							return a.AtMs > b.AtMs
						end
						return a.Seq > b.Seq
					end)
					local limit = math.min(query.Limit or 200, 500)
					while #out > limit do
						table.remove(out)
					end
					return out
				end)
			end,
			SettingsOf = function(_self, name)
				return watched(h, inst, function()
					return copy(h._pluginSettings[name] or { Rev = "", Fields = {} })
				end)
			end,
			SaveSettings = function(_self, name, values, rev, reset)
				local keys = {}
				for k in values do
					table.insert(keys, k)
				end
				table.sort(keys)
				local parts = { "SaveSettings", tostring(name) }
				for _, k in keys do
					local v = values[k]
					local list = type(v) == "table" and tostring(v) ~= "null"
					table.insert(parts, k .. "=" .. (if list then table.concat(v, ",") else tostring(v)))
				end
				for _, k in reset or {} do
					table.insert(parts, "-" .. k)
				end
				table.insert(parts, tostring(rev))
				call(table.concat(parts, " "))
				local form = h._pluginSettings[name]
				if form == nil or form.Rev ~= rev then
					return failed(sched, "h7/stale_form", "config.toml changed since the form was read")
				end
				-- As the host checks them: reset, then values by key.
				local function find(key)
					for _, f in form.Fields do
						if f.Key == key then
							return f
						end
					end
					return nil
				end
				local function setting(key)
					local f = find(key)
					if f == nil then
						return nil, failed(sched, "h7/setting_invalid", tostring(key) .. " is not a setting of " .. tostring(name))
					elseif f.Type == "secret" then
						return nil, failed(sched, "h7/setting_secret", tostring(key) .. " is a secret")
					end
					return f, nil
				end
				local unset = {}
				for _, k in reset or {} do
					if values[k] ~= nil then
						return failed(sched, "h7/setting_invalid", tostring(k) .. " is in both values and reset")
					end
					local _, err = setting(k)
					if err then
						return err
					end
				end
				for _, k in keys do
					local f, err = setting(k)
					if err then
						return err
					end
					local v = values[k]
					if isNull(v) then
						local text = f.Type == "string" or f.Type == "path" or f.Type == "model"
						if not f.Optional or (f.Default ~= nil and not text) then
							return failed(sched, "h7/setting_invalid", tostring(k) .. " cannot be unset")
						end
						unset[k] = if f.Default ~= nil then "" else "remove"
					elseif not fitsRules(f, v) then
						return failed(sched, "h7/setting_invalid", tostring(k) .. " is not a " .. tostring(f.Type))
					end
				end
				for _, f in form.Fields do
					local v = values[f.Key]
					if table.find(reset or {}, f.Key) or unset[f.Key] == "remove" then
						f.Value, f.IsSet = nil, false
					elseif unset[f.Key] == "" then
						f.Value, f.IsSet = "", true
					elseif v ~= nil then
						if sameValue(v, f.Default) then
							f.Value, f.IsSet = nil, false
						else
							f.Value, f.IsSet = copy(v), true
						end
					end
				end
				form.Rev = form.Rev .. "'"
				refresh(h)
				return future(true)
			end,
			KeysOf = function(_self, name, _win)
				return watched(h, inst, function()
					return copy(h._pluginKeys[name] or {})
				end)
			end,
			Rebind = function(_self, action, keys)
				local said = if keys == nil then "default" elseif #keys == 0 then "none" else table.concat(keys, " ")
				call("Rebind " .. tostring(action) .. " " .. said)
				local err = h.Plugins._fails.Rebind
				if err then
					h.Plugins._fails.Rebind = nil
					return failed(sched, err.code, err.message or err.code)
				end
				local leader = string.lower(native.keymap.Leader or "ctrl+space")
				for _, list in h._pluginKeys do
					for _, b in list do
						for _, k in if b.Action == action then keys or {} else {} do
							if reservedKey(k, b.Mode, leader) then
								return failed(sched, "h7/key_reserved", tostring(k) .. " is a key H7 keeps for itself")
							end
						end
					end
				end
				for name, list in h._pluginKeys do
					for _, b in list do
						if b.Action == action and keys ~= nil then
							b.Keys, b.Source = copy(keys), "user"
						elseif b.Action == action then
							local defaults = h._pluginKeyDefaults[name] or {}
							b.Keys, b.Source = copy(defaults[action] or b.Keys), "default"
						end
					end
				end
				refresh(h)
				return future(true)
			end,
			Grants = function(_self, name)
				return watched(h, inst, function()
					return copy(h._grants[name] or {})
				end)
			end,
			Revoke = function(_self, name, rule)
				call("Revoke " .. tostring(name) .. " " .. tostring(rule))
				local err = h.Plugins._fails.Revoke
				if err then
					h.Plugins._fails.Revoke = nil
					return failed(sched, err.code, err.message or err.code)
				end
				for i, g in h._grants[name] or {} do
					if g.Rule == rule then
						table.remove(h._grants[name], i)
						refresh(h)
						return future(true)
					end
				end
				return failed(sched, "h7/grant_unknown", tostring(rule) .. " is not an install grant of " .. tostring(name))
			end,
		})
	end

	-- Folders as the threads give them: every thread H7 holds, dormant ones
	-- too (held). Key, Trusted and FindUp follow h.Workspace and h7:About's
	-- Os; Sessions are Id-only stand-ins without sessions read.
	function build.Workspace()
		local mock = h.Workspace
		local function live()
			local out = {}
			for _, s in h._sessions do
				if held(s) then
					table.insert(out, s)
				end
			end
			return out
		end
		local function windows(): boolean
			return (h._about.Os or "linux") == "windows"
		end
		-- The path with / only, no . or .., no trailing slash; its case kept.
		local function tidy(path: string): string
			local parts = {}
			local p = string.gsub(path, "\\", "/")
			local root = string.match(p, "^%a:/") or string.match(p, "^//") or string.match(p, "^/") or ""
			for part in string.gmatch(string.sub(p, #root + 1), "[^/]+") do
				if part == ".." then
					table.remove(parts)
				elseif part ~= "." then
					table.insert(parts, part)
				end
			end
			return root .. table.concat(parts, "/")
		end
		-- Key as H7 makes it: on Windows backslashes and lower case; else
		-- the path as it is, case and all.
		local function keyFor(path: string): string
			local t = tidy(path)
			if windows() then
				return string.lower((string.gsub(t, "/", "\\")))
			end
			return t
		end
		local function inside(a: string, b: string): boolean
			local ka, kb = keyFor(a), keyFor(b)
			local sep = if windows() then "\\" else "/"
			return ka == kb or string.sub(ka, 1, #kb + 1) == kb .. sep or (string.sub(kb, -1) == sep and string.sub(ka, 1, #kb) == kb)
		end
		-- sessions read, declared or implied (drive, bypass).
		local function readsSessions(): boolean
			for key, decl in manifest.services or {} do
				if string.lower(key) == "sessions" and type(decl) == "table" then
					for _, scope in decl.scopes or {} do
						if scope == "read" or scope == "drive" or scope == "bypass" then
							return true
						end
					end
				end
			end
			return false
		end
		local function trusted(path: string): boolean
			local best, bestLen = true, -1
			for folder, on in mock._trust do
				local kf = keyFor(folder)
				if inside(path, folder) and #kf > bestLen then
					best, bestLen = on, #kf
				end
			end
			return best
		end
		local function describe(path: string)
			local key = keyFor(path)
			local sessions = {}
			local whole = readsSessions()
			for _, s in live() do
				if keyFor(s.Cwd) == key then
					table.insert(sessions, if whole then s else mock._standIn(s))
				end
			end
			local status = statusFor(h, path)
			return {
				Path = path,
				Key = key,
				Root = status and status.Root,
				MainRoot = status and (status.MainRoot or status.Root),
				Trusted = trusted(path),
				Threads = #sessions,
				Sessions = sessions,
			}
		end
		local function full(path, method: string): string
			if type(path) ~= "string" or not isFull(path) then
				error("h7/bad_argument: Workspace:" .. method .. " takes a full path, not " .. tostring(path), 3)
			end
			return path
		end
		return setmetatable({
			-- One per Key, by Key; Path is the first thread's.
			Folders = derived(sched, function()
				local seen, out = {}, {}
				for _, s in live() do
					local key = keyFor(s.Cwd)
					if not seen[key] then
						seen[key] = true
						table.insert(out, describe(s.Cwd))
					end
				end
				table.sort(out, function(a, b)
					return a.Key < b.Key
				end)
				return out
			end),
			-- nil outside $workspace (a thread's folder or below it), and
			-- for a path that is not a full one.
			Describe = function(_self, path)
				if type(path) ~= "string" or not isFull(path) then
					return nil
				end
				for _, s in live() do
					if inside(path, s.Cwd) then
						return describe(path)
					end
				end
				return nil
			end,
			-- nil, before looking, for a bad name or a dir that is not a
			-- full path in $workspace; then the nearest folder at or above
			-- dir where h.Workspace:SetFile put name.
			FindUp = function(_self, dir, name)
				if type(dir) ~= "string" or type(name) ~= "string" or not isFull(dir) then
					return nil
				end
				if name == "" or name == "." or name == ".." or string.find(name, "[/\\:]") then
					return nil
				end
				local at = tidy(dir)
				-- Nothing on a network share, as in H7.
				if string.sub(at, 1, 2) == "//" or not inWorkspace(h, dir) then
					return nil
				end
				while true do
					local candidate = if string.sub(at, -1) == "/" then at .. name else at .. "/" .. name
					for file in mock._files do
						if keyFor(file) == keyFor(candidate) then
							return if windows() then (string.gsub(candidate, "/", "\\")) else candidate
						end
					end
					local up = string.match(at, "^(.*)/[^/]+$")
					if up == nil then
						return nil
					end
					if up == "" or string.match(up, "^%a:$") then
						up ..= "/"
					end
					if up == at then
						return nil
					end
					at = up
				end
			end,
			Inside = function(_self, a, b)
				return inside(full(a, "Inside"), full(b, "Inside"))
			end,
		}, {
			__index = function(_, key)
				return missing("Workspace", key)
			end,
		})
	end

	function build.Approvals()
		local function narrow(_self, fn)
			if not granted("approvals", "narrow") then
				error("h7/scope_denied: Approvals:Narrow needs the narrow scope of approvals in plugin.toml", 2)
			end
			if type(fn) ~= "function" then
				error("h7/bad_argument: Approvals:Narrow takes a function", 2)
			end
			-- A second call replaces the first.
			local mine = { fn = fn }
			inst.narrower = mine
			return handle(function()
				if inst.narrower == mine then
					inst.narrower = nil
				end
			end)
		end
		local t = withSignals("Approvals", {
			-- h:Approval adds to it, h:ResolveApproval takes out.
			Pending = h._pending,
			Narrow = narrow,
		})
		if granted("approvals", "observe") then
			return t
		end
		-- Without observe (narrow implies it), Pending and the signals
		-- throw when read, with the host's message (services/approvals.rs).
		local observed = {
			Pending = "Approvals.Pending",
			Requested = "Approvals signals",
			Resolved = "Approvals signals",
		}
		for name in observed do
			rawset(t, name, nil)
		end
		local mt = getmetatable(t)
		local fallback = mt.__index
		mt.__index = function(self, key)
			local what = observed[key]
			if what then
				error(
					"h7/scope_denied: "
						.. PLUGIN
						.. " may not call "
						.. what
						.. ": add observe to [services] approvals in plugin.toml",
					2
				)
			end
			return fallback(self, key)
		end
		return t
	end

	-- Redact and NamesIn run H7's own scrubber (lua/scrub.luau). Get
	-- refuses a key that is not a secret = true setting, as the host does
	-- (services/secrets.rs), gives nil while h:SetSecret has not set it,
	-- and else a Secret: a handle Net fills in, never the value.
	function build.Secrets()
		return setmetatable({
			Get = function(_self, key)
				local decl = if type(key) == "string" then (manifest.settings or {})[key] else nil
				if type(decl) ~= "table" or decl.secret ~= true then
					error(
						string.format(
							'h7/bad_argument: %s has no secret setting "%s": declare it with secret = true in plugin.toml',
							PLUGIN,
							tostring(key)
						),
						2
					)
				end
				if h._secrets[key] == nil then
					return nil
				end
				return newSecret({ owner = PLUGIN, key = key, hosts = decl.hosts or {}, before = "", after = "" })
			end,
			Redact = function(_self, text, extraNames)
				return native.scrub.scrub(text, extraNames or {})
			end,
			NamesIn = function(_self, text)
				return native.scrub.names(text)
			end,
		}, {
			__index = function(_, key)
				return missing("Secrets", key)
			end,
		})
	end

	-- Fs over h.Fs's files, with the host's rules: the declared read and
	-- write folders, the H7 home (but $data), the agents' folders and,
	-- for a write, the protected names. Nothing throws: a refusal is nil,
	-- false or (false, err), as in H7.
	function build.Fs()
		local function roots(field: string)
			local _, user, data = fsHomes(h)
			local out = {}
			for _, entry in listed("fs", field) do
				local token, rest = fsToken(entry)
				local function add(base)
					table.insert(out, { base = base, root = if rest ~= "" then base .. "/" .. rest else base })
				end
				if token == "workspace" then
					for _, s in h._sessions do
						local st = s.State:Get()
						if st ~= "ended" and st ~= "dormant" and type(s.Cwd) == "string" then
							add(s.Cwd)
						end
					end
				elseif token == "data" then
					add(data)
				elseif token == "home" then
					add(user)
				elseif token == nil and fsNorm(entry) then
					table.insert(out, { base = string.match(entry, "^%a:[/\\]") or "/", root = entry })
				end
			end
			return out
		end
		local function check(path, field: string): (string?, any)
			local p, err = fsPath(h, path)
			if not p then
				return nil, err
			end
			local home, user, data = fsHomes(h)
			local function denied(why: string)
				return nil, h7error("h7/fs_denied", PLUGIN .. " may not " .. field .. " " .. path .. ": " .. why)
			end
			local admitting = {}
			for _, r in roots(field) do
				if under(p, r.root) then
					table.insert(admitting, r)
				end
			end
			if #admitting == 0 then
				return denied("add its folder to [services] fs " .. field .. " in plugin.toml")
			end
			local own = under(p, data)
			if under(p, home) and not own then
				return denied("in the H7 home, a plugin reaches only its own folder ($data)")
			end
			local first = fsNamesBelow(p, user)[1]
			if below(p, user) and first and FS_AGENT_HOMES[first] then
				return denied(first .. " holds an agent's login")
			end
			if field == "write" and not own then
				local name
				for i, r in admitting do
					local found = fsProtected(fsNamesBelow(p, r.base))
					if not found then
						name = nil
						break
					elseif i == 1 then
						name = found
					end
				end
				if name then
					return denied(name .. " holds agent or git settings, which no plugin writes")
				end
			end
			return p, nil
		end
		return setmetatable({
			Read = function(_self, path)
				local p = check(path, "read")
				local f = p and h.Fs._files[keyOf(p)]
				if not f or #f.text > FS_MAX_READ or utf8.len(f.text) == nil then
					return nil
				end
				return f.text
			end,
			Exists = function(_self, path)
				local p = check(path, "read")
				return p ~= nil and (h.Fs._files[keyOf(p)] ~= nil or fsIsDir(h, keyOf(p)))
			end,
			List = function(_self, dir)
				local p = check(dir, "read")
				if not p or not fsIsDir(h, keyOf(p)) then
					return nil
				end
				local key = keyOf(p)
				local prefix = if string.sub(key, -1) == "/" then key else key .. "/"
				local seen, out = {}, {}
				for k, f in h.Fs._files do
					if string.sub(k, 1, #prefix) == prefix then
						local rest = string.sub(f.path, #prefix + 1)
						local name = string.match(rest, "^[^/]+")
						local isDir = #name < #rest
						if not seen[name] then
							seen[name] = true
							table.insert(out, { Name = name, Dir = isDir, Size = if isDir then 0 else #f.text })
						end
					end
				end
				table.sort(out, function(a, b)
					return a.Name < b.Name
				end)
				return out
			end,
			Write = function(_self, path, text)
				if type(text) ~= "string" then
					error("h7/bad_argument: Fs:Write takes the file's text as a string", 2)
				end
				local p, err = check(path, "write")
				if not p then
					return false, err
				end
				local key = keyOf(p)
				if fsIsDir(h, key) then
					return false, h7error("h7/fs_failed", "cannot write " .. path .. ": it is a folder")
				end
				local at = 0
				while true do
					at = string.find(key, "/", at + 1, true)
					if not at then
						break
					end
					if h.Fs._files[string.sub(key, 1, at - 1)] then
						return false, h7error("h7/fs_failed", "cannot write " .. path .. ": a folder in it is a file")
					end
				end
				h.Fs._files[key] = { path = p, text = text }
				return true, nil
			end,
			Join = function(_self, dir: string, path: string)
				if string.match(path, "^[/\\]") or string.match(path, "^%a:[/\\]") or dir == "" then
					return path
				end
				if string.match(dir, "[/\\]$") then
					return dir .. path
				end
				return dir .. "/" .. path
			end,
			Parent = function(_self, path: string)
				local p = string.gsub(path, "[/\\]+$", "")
				if p == "" or string.match(p, "^%a:$") then
					return nil
				end
				local cut = string.match(p, "^.*()[/\\]")
				if not cut then
					return nil
				end
				local head = string.gsub(string.sub(p, 1, cut), "[/\\]+$", "")
				if head == "" or string.match(head, "^%a:$") then
					return string.sub(p, 1, #head + 1)
				end
				return head
			end,
		}, {
			__index = function(_, key)
				return missing("Fs", key)
			end,
		})
	end

	function build.Agents()
		local function list(session)
			return h._agents[session.Id] or {}
		end
		-- Whether plugin.toml gives `service` scope `scope` (Agents' start
		-- implies read), as H7 checks it.
		local function holds(service: string, scope: string): boolean
			for key, decl in manifest.services or {} do
				if string.lower(key) == service and type(decl) == "table" then
					for _, s in decl.scopes or {} do
						if s == scope or (service == "agents" and s == "start" and scope == "read") then
							return true
						end
					end
				end
			end
			return false
		end
		local function need(scope: string, method: string)
			if not holds("agents", scope) then
				error("h7/scope_denied: " .. PLUGIN .. " may not call " .. method .. ": add " .. scope .. " to [services] agents in plugin.toml", 3)
			end
		end
		return withSignals("Agents", {
			For = function(_self, session)
				need("read", "Agents:For")
				return watched(h, inst, function()
					return table.clone(list(session))
				end)
			end,
			Get = function(_self, session, id)
				need("read", "Agents:Get")
				for _, a in list(session) do
					if a.Id == id then
						return a
					end
				end
				return nil
			end,
			Watch = function(self, session, id)
				need("read", "Agents:Watch")
				return watched(h, inst, function()
					return self:Get(session, id)
				end)
			end,
			-- A new thread in spec.Cwd, named spec.Name; h.Agents.Started
			-- keeps each spec. Without the start scope it raises
			-- h7/scope_denied, and a Mode that turns approvals off without
			-- Sessions' bypass fails with it. A Cwd StartSpec does not allow
			-- fails with h7/agents_denied.
			Start = function(_self, spec)
				need("start", "Agents:Start")
				table.insert(h.Agents.Started, copy(spec))
				if type(spec) == "table" and spec.Mode == "bypassPermissions" and not holds("sessions", "bypass") then
					return failed(sched, "h7/scope_denied", PLUGIN .. " may not start a thread with approvals off: add bypass to [services] sessions in plugin.toml")
				end
				if h.Agents._fail then
					local err = h.Agents._fail
					return failed(sched, err.code, err.message)
				end
				if not mayStartIn(h, spec.Cwd) then
					return failed(sched, "h7/agents_denied", tostring(spec.Cwd) .. " is outside $workspace")
				end
				local s = h:Session({ Cwd = spec.Cwd, Name = spec.Name, Model = spec.Model, Mode = spec.Mode })
				table.insert(h.Agents.Threads, s)
				return future(s)
			end,
		})
	end

	-- The rows the test set with h.History:SetUsage and :SetPluginUsage.
	function build.History()
		local mock = h.History
		local function since(rows, opts)
			local from = opts and opts.SinceMs
			local out = {}
			for _, row in rows do
				-- A row may carry AtMs to test SinceMs; one without always counts.
				if from == nil or row.AtMs == nil or row.AtMs >= from then
					local kept = copy(row)
					kept.AtMs = nil
					table.insert(out, kept)
				end
			end
			return out
		end
		return setmetatable({
			Usage = function(_self, opts)
				table.insert(mock.Calls, "Usage")
				return future(since(mock._usage, opts))
			end,
			PluginUsage = function(_self, opts)
				table.insert(mock.Calls, "PluginUsage")
				return future(since(mock._plugins, opts))
			end,
		}, {
			__index = function(_, key)
				return missing("History", key)
			end,
		})
	end

	-- Claude's model ids as its driver labels them (h7-claude
	-- model_label): "claude-opus-5-5[1m]" -> "opus 5.5",
	-- "claude-3-5-haiku-20241022" -> "haiku 3.5". Other backends keep the id.
	local function modelLabel(backend: string, model: string): string
		if backend ~= "claude" then
			return model
		end
		local name = string.lower((string.gsub(model, "^%s*(.-)%s*$", "%1")))
		name = (string.gsub(name, "%[.*%]$", ""))
		name = (string.gsub(name, "^claude%-", ""))
		name = (string.gsub(name, "%-%d%d%d%d%d%d%d%d$", ""))
		-- Digits in dash-separated parts, none empty: "5-5", "4".
		local function version(v: string?): boolean
			return v ~= nil and string.match(v, "^%d[%d%-]*$") ~= nil and string.sub(v, -1) ~= "-" and not string.find(v, "%-%-")
		end
		local f, v = string.match(name, "^(%a+)%-(.+)$")
		if not (f and version(v)) then
			v, f = string.match(name, "^(.+)%-(%a+)$")
		end
		if f and version(v) then
			return f .. " " .. (string.gsub(v, "%-", "."))
		end
		return name
	end

	function build.Windows()
		local windows = withSignals("Windows", {
			All = derived(sched, function()
				return table.clone(h._windows)
			end),
			Focused = derived(sched, function()
				return h:_focusedWindow()
			end),
			Get = function(_self, id)
				for _, w in h._windows do
					if w.Id == id then
						return w
					end
				end
				return nil
			end,
			Showing = function(_self, session)
				local out = {}
				for _, w in h._windows do
					if w.Session:Get() == h.Workspace._session(session) then
						table.insert(out, w)
					end
				end
				return out
			end,
		})
		-- Showing matches windows by the thread they show, with sessions
		-- read or without it, as H7 does.
		local showing = rawget(windows, "Showing")
		rawset(windows, "Showing", function(self_, session)
			local outer = sched.current
			sched.current = nil
			local ok, out = pcall(showing, self_, session)
			sched.current = outer
			if not ok then
				error(out, 0)
			end
			return out
		end)
		return windows
	end

	-- Theme (apis/theme/Theme.d.luau): palettes and the motion spec land
	-- in h.Theme, where specs read them.
	function build.Theme()
		local mock = h.Theme
		return setmetatable({
			Current = watched(h, inst, function()
				local name = mock.Current
				local palette = name and mock.Palettes[name]
				return {
					Name = name or "ember",
					Light = palette ~= nil and isLight(palette.bg),
				}
			end),
			Reduced = watched(h, inst, function()
				local spec = mock.Motion
				return mock._clientReduced == true or (spec ~= nil and spec.Reduced == true)
			end),
			Ms = function(_self, token)
				if type(token) == "number" then
					return token
				end
				local tokens = if mock.Motion then mock.Motion.Tokens or {} else {}
				local ms = tokens[token] or BUILT_IN_MS[token]
				if ms == nil then
					error("h7/bad_argument: " .. tostring(token) .. " is not a motion token", 2)
				end
				return ms
			end,
			Register = function(_self, name, palette)
				local problem = paletteProblem(palette)
				if problem then
					error(problem, 2)
				end
				mock.Palettes[name] = copy(palette)
				refresh(h)
				return handle(function()
					mock.Palettes[name] = nil
					refresh(h)
				end)
			end,
			Use = function(_self, name)
				if mock.Palettes[name] == nil then
					error("h7/bad_argument: no palette " .. tostring(name) .. ": Theme:Register it first", 2)
				end
				mock.Current = name
				refresh(h)
			end,
			SetMotion = function(_self, spec)
				mock.Motion = copy(spec)
				refresh(h)
			end,
		}, {
			__index = function(_, key)
				return missing("Theme", key)
			end,
		})
	end

	-- Tools:Register as H7 checks it: a tool plugin.toml declares, once,
	-- with no Input or the manifest's (as JSON). h:CallTool runs it.
	function build.Tools()
		return withSignals("Tools", {
			Register = function(_self, spec)
				if type(spec) ~= "table" or type(spec.Name) ~= "string" then
					error("Tools:Register: Name is a string", 2)
				end
				local name = spec.Name
				if type(spec.Handler) ~= "function" then
					error("Tools:Register: Handler is a function", 2)
				end
				local decl = (manifest.tools or {})[name]
				if type(decl) ~= "table" then
					error(`Tools:Register: "{name}" is not declared; add [tools.{name}] to plugin.toml`, 2)
				end
				if inst.tools[name] then
					error(`Tools:Register: "{name}" is registered already; Remove its handle first`, 2)
				end
				if spec.Input ~= nil and not sameJson(spec.Input, decl.input or { type = "object" }) then
					error(
						`h7/tool_schema: Tools:Register: Input differs from the schema [tools.{name}] declares in plugin.toml; `
							.. "the agent sees that one, so change it there or leave Input out",
						2
					)
				end
				inst.tools[name] = spec
				return handle(function()
					if inst.tools[name] == spec then
						inst.tools[name] = nil
					end
				end)
			end,
		})
	end

	-- The window a Clipboard argument names (a FakeWindow or its Id), nil
	-- for nil; anything else is h7/bad_argument, as in H7.
	local function clipboardWindow(win, method: string)
		if win == nil then
			return nil
		end
		local id = if type(win) == "table" then rawget(win, "Id") else win
		if type(id) == "number" and id >= 0 and id % 1 == 0 then
			for _, w in h._windows do
				if w.Id == id then
					return w
				end
			end
			return { Id = id, _gone = true }
		end
		error("h7/bad_argument: Clipboard:" .. method .. " takes a Window, not " .. typeof(win), 3)
	end

	-- A Future the window answers later, as H7's: pending until the
	-- scheduler runs, so a Run cannot Await it.
	local function answered(value, err)
		local f = newFuture(sched)
		sched.spawn(function()
			f:_settle(value, err)
		end)
		return f
	end

	-- The clipboard: h.Clipboard holds its text and what was copied.
	function build.Clipboard()
		return setmetatable({
			Copy = function(_self, text, win)
				if type(text) == "number" then
					text = tostring(text)
				elseif type(text) ~= "string" then
					error("h7/bad_argument: Clipboard:Copy takes a string, not " .. typeof(text), 2)
				end
				local target = clipboardWindow(win, "Copy") or h._windows[1]
				if #text > 1024 * 1024 then
					return answered(
						nil,
						h7error("h7/bad_argument", PLUGIN .. " copied " .. #text .. " bytes; Clipboard:Copy takes at most " .. 1024 * 1024)
					)
				end
				if target == nil or target._gone or h.Clipboard._refuse then
					return answered(false)
				end
				table.insert(h.Clipboard.Copied, text)
				h.Clipboard._text = text
				return answered(true)
			end,
			-- Reads only in the Run of a key or command the test pressed in
			-- that window, before the Run first yields: sched.invoked.
			Read = function(_self, win)
				if not table.find(listed("clipboard", "scopes"), "read") then
					local key = "clipboard"
					for k in manifest.services or {} do
						if string.lower(k) == "clipboard" then
							key = k
						end
					end
					error(
						"h7/scope_denied: "
							.. PLUGIN
							.. " needs the read scope of Clipboard: add it to [services] "
							.. key
							.. " in plugin.toml",
						2
					)
				end
				local target = clipboardWindow(win, "Read")
				if target == nil then
					error("h7/bad_argument: Clipboard:Read takes a Window, not nil", 2)
				end
				-- Outside the Run that may read: nil at once (reach.rs read).
				local now = sched.invoked
				if now == nil or now.co ~= coroutine.running() or now.window.Id ~= target.Id then
					return settledNow(sched, nil)
				end
				return answered(if h.Clipboard._refuse then nil else h.Clipboard._text)
			end,
		}, {
			__index = function(_, key)
				return missing("Clipboard", key)
			end,
		})
	end

	-- Backends (apis/backends/Backends.d.luau): h.Backends:Set adds or
	-- replaces one; Claude Code is there from the start.
	function build.Backends()
		local mock = h.Backends
		-- A backend the mock does not list, as Of still gives one.
		local function generic(id: string)
			return {
				Id = id,
				Name = id,
				Enabled = true,
				Experimental = false,
				Caps = {
					Steer = false,
					Fork = true,
					Resume = true,
					Effort = true,
					Plan = true,
					Mcp = true,
					Subagents = true,
					UsageLimits = id == "claude",
				},
				Modes = {},
				Models = {},
				Efforts = {},
			}
		end
		local function get(id)
			for _, info in mock._all do
				if info.Id == id then
					return copy(info)
				end
			end
			return nil
		end
		return withSignals("Backends", {
			All = watched(h, inst, function()
				return copy(mock._all)
			end),
			Get = function(_self, id)
				return get(id)
			end,
			Of = function(_self, session)
				return get(session.Backend) or generic(session.Backend)
			end,
			-- The catalog's label for a model it lists, else the short
			-- label of a full id ("claude-opus-5-5[1m]" is "opus 5.5").
			ModelLabel = function(_self, backend, model)
				local info = get(backend)
				for _, choice in if info then info.Models else {} do
					if choice.Id == model then
						return choice.Label
					end
				end
				return modelLabel(tostring(backend), tostring(model))
			end,
			Usage = function(_self, id)
				if not get(id) then
					error("h7/bad_argument: Backends:Usage: no backend " .. tostring(id), 2)
				end
				local usage = mock._usage[id]
				if type(usage) == "string" then
					return failed(sched, "h7/unavailable", usage)
				end
				return done(sched, copy(usage))
			end,
		})
	end

	function build.Input()
		-- The plugin's bindings as the server resolves them from plugin.toml
		-- [keys.<action>] (native.keymap): reserved keys dropped, <leader>
		-- spelled out, MapSpec.Keys, Mode and Desc never read.
		local function bindings()
			local out = {}
			for _, b in native.keymap.Bindings do
				table.insert(out, copy(b))
			end
			table.sort(out, function(a, b)
				return a.Action < b.Action
			end)
			return out
		end
		return setmetatable({
			Leader = state(sched, native.keymap.Leader),
			Bindings = derived(sched, bindings),
			BindingsIn = function(_self, win)
				if type(win) ~= "table" then
					error("h7/bad_argument: Input:BindingsIn takes a Window", 2)
				end
				return derived(sched, bindings)
			end,
			Command = function(_self, spec)
				local name = tostring(spec.Name)
				if (manifest.commands or {})[spec.Name] == nil then
					error(`h7/lazy_undeclared: {PLUGIN} adds /{name}, which plugin.toml does not declare: add [commands.{name}]`, 2)
				end
				inst.commands[spec.Name] = spec
				return handle(function()
					inst.commands[spec.Name] = nil
				end)
			end,
			Map = function(_self, spec)
				local action = tostring(spec.Action)
				local declared = native.keymap.Bindings[PLUGIN .. "." .. action]
				if not declared then
					error(`h7/lazy_undeclared: {PLUGIN} maps {action}, which plugin.toml does not declare: add [keys.{action}]`, 2)
				end
				spec = { Action = spec.Action, Keys = table.clone(declared.Keys), Mode = declared.Mode, Run = spec.Run }
				table.insert(inst.keys, spec)
				return handle(removeFrom(inst.keys, spec))
			end,
			-- One idle action an instance: a second call replaces the first.
			-- FakeWindow:Idle runs it, as the window's idle key would.
			Idle = function(_self, spec)
				if type(spec) ~= "table" or type(spec.AfterMs) ~= "number" or type(spec.Run) ~= "function" then
					error("h7/bad_argument: Input:Idle takes { AfterMs = ..., Run = ... }", 2)
				end
				inst.idle = spec
				return handle(function()
					if inst.idle == spec then
						inst.idle = nil
					end
				end)
			end,
			KeysFor = function(_self, action)
				return derived(sched, function()
					local bound = h._bound[action]
					if bound then
						return table.clone(bound)
					end
					for _, spec in inst.keys do
						if PLUGIN .. "." .. spec.Action == action then
							return table.clone(spec.Keys)
						end
					end
					return {}
				end)
			end,
		}, {
			__index = function(_, key)
				return missing("Input", key)
			end,
		})
	end

	function build.UI()
		local ui = {}
		for _, name in
			{
				"Text",
				"Row",
				"Column",
				"Stack",
				"Box",
				"Spacer",
				"List",
				"Table",
				"Tree",
				"Tabs",
				"Progress",
				"Spinner",
				"Badge",
				"KeyHint",
				"Time",
				"Markdown",
				"Code",
				"Diff",
				"Form",
				"TextField",
				"NumberField",
				"Toggle",
				"Select",
			}
		do
			ui[name] = function(props)
				return { _node = name, props = props or {} }
			end
		end
		-- The host's checks (plugins_v2/views.rs and rows.rs, surfaces.rs),
		-- with its messages: qa/fixtures/ui-refusals.json holds the cases
		-- both must refuse alike (tests/harness_ui.rs here, views.rs there).
		local function refuse(text: string)
			error("h7/bad_argument: " .. text, 3)
		end
		local function specTable(spec, call: string, example: string)
			if type(spec) ~= "table" then
				error("h7/bad_argument: " .. call .. " takes a table: " .. call .. "(" .. example .. ")", 3)
			end
			return spec
		end
		-- A spec's field as h7_api::glue::field reads it: mlua's conversion,
		-- its error after "Record.Key: ". kind is "String", "f64", "u32",
		-- "bool" or "function"; nil is taken when optional.
		local function field(spec, record: string, key: string, kind: string, optional: boolean?)
			local v = spec[key]
			if v == nil and optional then
				return nil
			end
			local got, expected = nil, nil
			if kind == "String" then
				got = if type(v) == "string" then v elseif type(v) == "number" then tostring(v) else nil
				expected = " (expected string or number)"
			elseif kind == "f64" or kind == "u32" then
				-- mlua takes a string that reads as a number too.
				got = if type(v) == "number" then v elseif type(v) == "string" then tonumber(v) else nil
				if kind == "u32" and got ~= nil and (got < 0 or got > 4294967295 or got ~= got) then
					got = nil
				end
				expected = " (expected number or string coercible to number)"
			elseif kind == "bool" then
				got = if type(v) == "boolean" then v else nil
				expected = ""
			else
				got = if type(v) == "function" then v else nil
				expected = ""
			end
			if got == nil then
				error(string.format("h7/bad_argument: %s.%s: error converting Lua %s to %s%s", record, key, type(v), kind, expected), 3)
			end
			return got
		end
		-- A view's id as views.rs takes it (bars: the decoration and custom
		-- row ids, which also key a row).
		local function viewId(id: string, bars: boolean): boolean
			return #id > 0 and #id <= 64 and not string.find(id, if bars then "[/#|]" else "[/#]")
		end
		local BARS = { "top", "status", "composer.left", "composer.right", "winbar" }
		local PLACES = { "replace", "below", "label", "gutter" }
		local ROW_KINDS = { "user", "assistant", "thinking", "tool", "notice", "custom" }
		local TOOL_KINDS = { "run", "look", "edit", "create", "web", "agent", "plan", "mcp", "other" }
		local function level(call: string, lvl)
			if lvl == nil or lvl == "info" or lvl == "warn" or lvl == "error" then
				return
			end
			local shown = if type(lvl) == "string" then '"' .. lvl .. '"' else tostring(lvl)
			error("h7/bad_argument: " .. call .. "'s level is \"info\", \"warn\" or \"error\", not " .. shown, 3)
		end
		-- The thread a Session argument names (rows.rs session_id): a
		-- session, or a table with its Id (a row's Session without
		-- sessions.read). nil for a thread the harness does not hold.
		local function sessionOf(value, call: string)
			if type(value) == "table" and rawget(value, "_rows") then
				return value
			end
			local id = if type(value) == "table" then rawget(value, "Id") else nil
			if type(id) ~= "string" then
				error("h7/bad_argument: " .. call .. " takes a Session", 3)
			end
			for _, s in h._sessions do
				if s.Id == id then
					return s
				end
			end
			return nil
		end
		function ui.Segment(_self, spec)
			spec = specTable(spec, "UI:Segment", '{ Id = "x", Bar = "status", Render = ... }')
			field(spec, "SegmentSpec", "Id", "String")
			local bar = field(spec, "SegmentSpec", "Bar", "String")
			field(spec, "SegmentSpec", "Order", "f64", true)
			if not table.find(BARS, bar) then
				refuse(string.format("Bar %q is one of %s", bar, table.concat(BARS, ", ")))
			end
			if type(spec.Render) ~= "function" then
				error("h7/bad_argument: a segment needs Render = function(scope, win) ... end", 2)
			end
			table.insert(inst.segments, spec)
			return handle(removeFrom(inst.segments, spec))
		end
		function ui.Decorate(_self, spec)
			spec = specTable(spec, "UI:Decorate", '{ Id = "x", Rows = "tool", Place = "below", Render = ... }')
			local id = field(spec, "DecorationSpec", "Id", "String")
			if not viewId(id, true) then
				refuse(string.format("DecorationSpec.Id %q cannot name a view", id))
			end
			local rows = {}
			if type(spec.Rows) == "string" then
				rows = { spec.Rows }
			elseif type(spec.Rows) == "table" then
				for _, kind in ipairs(spec.Rows) do
					table.insert(rows, tostring(kind))
				end
			else
				refuse("DecorationSpec.Rows is a row kind or a list of them")
			end
			local toolKinds = spec.ToolKinds
			if toolKinds ~= nil and type(toolKinds) ~= "table" then
				field(spec, "DecorationSpec", "ToolKinds", "Vec<String>")
			end
			local place = field(spec, "DecorationSpec", "Place", "String")
			-- check_decoration, in its order.
			if not table.find(PLACES, place) then
				refuse(string.format("place %q is not one of %s", place, table.concat(PLACES, ", ")))
			elseif #rows == 0 then
				refuse("it is on no kind of row")
			elseif table.find(rows, "custom") then
				refuse("decorations on custom rows are not drawn yet")
			elseif table.find(rows, "batch") then
				refuse("folded batches are the client's: decorate their tool rows")
			end
			for _, kind in rows do
				if not table.find(ROW_KINDS, kind) then
					refuse(string.format("row kind %q is not one of %s", kind, table.concat(ROW_KINDS, ", ")))
				end
			end
			for _, kind in toolKinds or {} do
				if not table.find(TOOL_KINDS, kind) then
					refuse(string.format("tool kind %q is not one of %s", tostring(kind), table.concat(TOOL_KINDS, ", ")))
				end
			end
			if type(spec.Render) ~= "function" then
				error("h7/bad_argument: a decoration needs Render = function(scope, row, win) ... end", 2)
			end
			table.insert(inst.decorations, spec)
			return handle(removeFrom(inst.decorations, spec))
		end
		function ui.InsertRow(_self, session, spec)
			local s = sessionOf(session, "UI:InsertRow")
			spec = specTable(spec, "UI:InsertRow", 'session, { Id = "x", Render = ... }')
			local id = field(spec, "CustomRowSpec", "Id", "String")
			if not viewId(id, true) then
				refuse(string.format("CustomRowSpec.Id %q cannot name a view", id))
			end
			field(spec, "CustomRowSpec", "After", "String", true)
			field(spec, "CustomRowSpec", "Render", "function")
			if s == nil then
				return handle(function() end)
			end
			local row = { Id = id, Kind = "custom", Session = s, _spec = spec, _owner = inst }
			table.insert(s._rows, row)
			return handle(removeFrom(s._rows, row))
		end
		local function openable(kind, spec)
			local o = { Closed = newSignal(sched) }
			function o.Open(_self, win, props)
				win:_close(spec)
				table.insert(win._fronts, { kind = kind, spec = spec, props = props, openable = o, _owner = inst })
			end
			function o.Close(_self, win)
				if win:_close(spec) then
					o.Closed:_fire(win)
				end
			end
			function o.Toggle(self, win, props)
				if win:_isOpen(spec) then
					self:Close(win)
				else
					self:Open(win, props)
				end
			end
			function o.IsOpen(_self, win)
				return derived(sched, function()
					return win:_isOpen(spec)
				end)
			end
			function o.Remove(_self)
				for _, w in h._windows do
					w:_close(spec)
				end
			end
			return o
		end
		function ui.Split(_self, spec)
			spec = specTable(spec, "UI:Split", '{ Id = "x", Side = "right", Size = 40, Render = ... }')
			local id = field(spec, "SplitSpec", "Id", "String")
			if not viewId(id, false) then
				refuse(string.format("SplitSpec.Id %q cannot name a view", id))
			end
			local side = field(spec, "SplitSpec", "Side", "String")
			if side ~= "left" and side ~= "right" and side ~= "bottom" then
				refuse(string.format('SplitSpec.Side is "left", "right" or "bottom", not %q', side))
			end
			local size = field(spec, "SplitSpec", "Size", "f64")
			if size ~= size or size == math.huge or size <= 0 then
				refuse("SplitSpec.Size is a number of columns, or a fraction below 1, not " .. tostring(size))
			end
			field(spec, "SplitSpec", "MinColumns", "u32", true)
			return openable("split", spec)
		end
		function ui.Float(_self, spec)
			spec = specTable(spec, "UI:Float", '{ Id = "x", Render = ... }')
			local id = field(spec, "FloatSpec", "Id", "String")
			if not viewId(id, false) then
				refuse(string.format("FloatSpec.Id %q cannot name a view", id))
			end
			field(spec, "FloatSpec", "Anchor", "String", true)
			field(spec, "FloatSpec", "Width", "u32", true)
			field(spec, "FloatSpec", "Height", "u32", true)
			field(spec, "FloatSpec", "Focus", "bool", true)
			return openable("float", spec)
		end
		function ui.Screen(_self, spec)
			spec = specTable(spec, "UI:Screen", '{ Id = "x", Render = ... }')
			local id = field(spec, "ScreenSpec", "Id", "String")
			if not viewId(id, false) then
				refuse(string.format("ScreenSpec.Id %q cannot name a view", id))
			end
			field(spec, "ScreenSpec", "AnyKeyCloses", "bool", true)
			return openable("screen", spec)
		end
		function ui.Toast(_self, target, text, lvl)
			level("UI:Toast", lvl)
			for _, w in h._windows do
				if target == nil or target == w or target == w._shown() then
					table.insert(w.Toasts, text)
				end
			end
		end
		function ui.Notice(_self, session, text, lvl)
			local s = sessionOf(session, "UI:Notice")
			level("UI:Notice", lvl)
			if s then
				table.insert(s._rows, { Id = "notice-" .. #s._rows + 1, Kind = "notice", Session = s, Text = text })
			end
		end
		function ui.SetWorkingWords(_self, words, opts)
			h._workingWords = copy(words)
			h._workingWordsOpts = if opts then copy(opts) else nil
		end
		return setmetatable(ui, {
			__index = function(_, key)
				return missing("UI", key)
			end,
		})
	end

	local function generic(name)
		return withSignals(name, {})
	end

	-- Plugins refuses as the host does (services/plugins.rs): a manage
	-- member throws h7/scope_denied unless [services] plugins declares
	-- scopes = ["manage"], and the host's argument, self and h7/busy
	-- checks come before the mock's own behavior.
	local MANAGE = {}
	for _, key in
		{ "All", "Costs", "Log", "Health", "Registry", "Detail", "Install", "Update", "Remove", "Enable",
			"SettingsOf", "SaveSettings", "KeysOf", "Rebind", "Grants", "Revoke", "Reload" }
	do
		MANAGE[key] = true
	end
	local function gatedPlugins(mock)
		local manage = table.find(listed("plugins", "scopes"), "manage") ~= nil
		local function refuse(code: string, text: string)
			error(code .. ": " .. text, 3)
		end
		local function named(method: string, name)
			if type(name) ~= "string" or #name > 40 or string.match(name, "^[a-z][a-z0-9%-]*$") == nil then
				refuse("h7/bad_argument", "Plugins:" .. method .. ": " .. tostring(name) .. " is not a plugin name")
			end
		end
		local function idle(method: string, name: string)
			for _, j in h.Plugins._jobs do
				local step = j.Step:Get()
				if j.Name == name and step ~= "done" and step ~= "failed" and step ~= "declined" then
					refuse("h7/busy", "Plugins:" .. method .. ": " .. name .. " is already being changed; try again when that ends")
				end
			end
		end
		-- A plugin H7 has installed: one h.Plugins:Set lists, or one the
		-- test gave data of (its table in given).
		local function installed(method: string, name: string, given)
			for _, p in h._plugins do
				if p.Name == name then
					return
				end
			end
			if given[name] == nil then
				refuse("h7/not_found", "Plugins:" .. method .. ": no plugin is named " .. name)
			end
		end
		local function strings(method: string, what: string, list)
			if list == nil then
				return
			end
			if type(list) ~= "table" then
				refuse("h7/bad_argument", "Plugins:" .. method .. ": " .. what .. " is a list of strings, or nil")
			end
			for _, v in list do
				if type(v) ~= "string" then
					refuse("h7/bad_argument", "Plugins:" .. method .. ": " .. what .. " lists strings")
				end
			end
		end
		local checks = {
			Install = function(name)
				named("Install", name)
				idle("Install", name)
			end,
			Update = function(name)
				if name ~= nil then
					named("Update", name)
					idle("Update", name)
				end
			end,
			Remove = function(name)
				named("Remove", name)
				if name == PLUGIN then
					refuse("h7/bad_argument", "Plugins:Remove: a plugin cannot remove itself")
				end
				idle("Remove", name)
			end,
			Enable = function(name, on)
				if type(on) ~= "boolean" then
					refuse("h7/bad_argument", "Plugins:Enable(name, on): on must be true or false")
				end
				if name == "builtin" then
					refuse("h7/bad_argument", "Plugins:Enable: builtin is part of H7 and cannot be turned off")
				end
				named("Enable", name)
				local known = false
				for _, p in h._plugins do
					known = known or p.Name == name
				end
				if not known then
					refuse("h7/not_found", "Plugins:Enable: no plugin is named " .. name)
				end
				if not on and name == PLUGIN then
					refuse("h7/bad_argument", "Plugins:Enable: a plugin cannot turn itself off")
				end
			end,
			Reload = function(name)
				named("Reload", name)
			end,
			Health = function(name)
				named("Health", name)
			end,
			-- The host parses version as semver: "1.2.0", "1.2.0-rc.1".
			Detail = function(name, version)
				named("Detail", name)
				if version == nil then
					return
				end
				if type(version) ~= "string" then
					refuse("h7/bad_argument", "Plugins:Detail: version is a string like \"1.2.0\", not a " .. typeof(version))
				end
				local core, rest = string.match(version, "^(%d+%.%d+%.%d+)(.*)$")
				local tidy = core ~= nil
					and string.match(core, "^0%d") == nil
					and string.find(core, "%.0%d") == nil
					and (rest == "" or string.match(rest, "^[%-%+][%w%.%-%+]+$") ~= nil)
				if not tidy then
					refuse("h7/bad_argument", "Plugins:Detail: " .. string.format("%q", version) .. " is not a version like 1.2.0")
				end
			end,
			SettingsOf = function(name)
				named("SettingsOf", name)
				installed("SettingsOf", name, h._pluginSettings)
			end,
			SaveSettings = function(name, values, rev, reset)
				named("SaveSettings", name)
				if type(values) ~= "table" then
					refuse("h7/bad_argument", "Plugins:SaveSettings: values is a table of setting keys")
				end
				if type(rev) ~= "string" then
					refuse("h7/bad_argument", "Plugins:SaveSettings: rev is the form's Rev, a string")
				end
				strings("SaveSettings", "reset", reset)
				installed("SaveSettings", name, h._pluginSettings)
			end,
			KeysOf = function(name, win)
				named("KeysOf", name)
				if win ~= nil and type(win) ~= "table" then
					refuse("h7/bad_argument", "Plugins:KeysOf: win is a Window, or nil")
				end
				installed("KeysOf", name, h._pluginKeys)
			end,
			Rebind = function(action, keys)
				if type(action) ~= "string" then
					refuse("h7/bad_argument", "Plugins:Rebind: the action is a string, \"<plugin>.<name>\"")
				end
				strings("Rebind", "keys", keys)
				for _, list in h._pluginKeys do
					for _, b in list do
						if b.Action == action then
							return
						end
					end
				end
				refuse("h7/not_found", "Plugins:Rebind: no plugin declares the action " .. action)
			end,
			Grants = function(name)
				named("Grants", name)
			end,
			Revoke = function(name, rule)
				named("Revoke", name)
				if type(rule) ~= "string" then
					refuse("h7/bad_argument", "Plugins:Revoke: the rule is a string")
				end
			end,
		}
		return setmetatable({}, {
			__index = function(_, key)
				if MANAGE[key] and not manage then
					local text = "Plugins." .. tostring(key) .. " needs the manage scope: add it to [services] plugins in plugin.toml"
					if key == "All" then
						error("h7/scope_denied: " .. text, 2)
					end
					return function()
						error("h7/scope_denied: " .. text, 2)
					end
				end
				if h.Plugins._unavailable[key] then
					local text = "Plugins." .. tostring(key) .. " is not available in this H7 yet"
					if key == "All" then
						error("h7/unavailable: " .. text, 2)
					end
					return function()
						error("h7/unavailable: " .. text, 2)
					end
				end
				local value = mock[key]
				local check = checks[key]
				if check == nil or type(value) ~= "function" then
					return value
				end
				return function(_self, ...)
					check(...)
					return value(mock, ...)
				end
			end,
		})
	end

	function inst.get(name: string)
		local service = inst.services[name]
		if service == nil then
			local built = if build[name] then build[name]() else generic(name)
			if name == "Plugins" then
				built = gatedPlugins(built)
			end
			service = guarded(name, built)
			inst.services[name] = service
		end
		return service
	end

	-- History (services/history.rs) on top of what build.History, or the
	-- generic mock, gives: Scan and Read over the chats h.History:SetChats
	-- and :SetEntries set, and the host's scope and SinceMs checks on every
	-- member. Scan and Read need read; Usage and PluginUsage need usage,
	-- which read implies.
	local function extendHistory(service)
		local function since(method: string, opts)
			local v = if type(opts) == "table" then opts.SinceMs else nil
			if v ~= nil and (type(v) ~= "number" or v ~= v or v < 0 or v == math.huge) then
				error("h7/bad_argument: " .. method .. ": SinceMs is a time in Unix milliseconds", 3)
			end
		end
		for _, method in { "Usage", "PluginUsage" } do
			local inner = rawget(service, method)
			if inner ~= nil then
				rawset(service, method, function(self, opts)
					h:_require("History", "usage", 2)
					since("History:" .. method, opts)
					return inner(self, opts)
				end)
			end
		end
		local function key(c): string
			return c.Backend .. "\t" .. c.ChatId
		end
		-- One batch of 200 after cursor, by backend then chat id; the
		-- cursor is the last one's key, as scan_job makes it.
		rawset(service, "Scan", function(_self, cursor)
			h:_require("History", "read", 2)
			if cursor ~= nil and type(cursor) ~= "string" then
				error("h7/bad_argument: History:Scan: cursor is the Cursor of the last batch, or nil", 2)
			end
			local mock = h.History
			table.insert(mock.Calls, "Scan")
			local all, seen = {}, {}
			for _, c in mock._chats do
				if not seen[key(c)] then
					seen[key(c)] = true
					table.insert(all, c)
				end
			end
			table.sort(all, function(a, b)
				return key(a) < key(b)
			end)
			local batch, more = {}, false
			for _, c in all do
				if cursor == nil or key(c) > cursor then
					if #batch == 200 then
						more = true
						break
					end
					table.insert(batch, copy(c))
				end
			end
			return future({ Chats = batch, Cursor = if more then key(batch[#batch]) else nil })
		end)
		-- The newest limit entries (default 500, at most 5000), oldest first.
		rawset(service, "Read", function(_self, chatId, limit)
			h:_require("History", "read", 2)
			if type(chatId) ~= "string" then
				error("h7/bad_argument: History:Read takes a chat id, not " .. typeof(chatId), 2)
			end
			local n = 500
			if limit ~= nil then
				if type(limit) ~= "number" or limit ~= limit or limit < 1 or limit == math.huge then
					error("h7/bad_argument: History:Read: limit is a number, 1 or more", 2)
				end
				n = math.min(math.floor(limit), 5000)
			end
			local mock = h.History
			table.insert(mock.Calls, "Read")
			local entries = mock._entries[chatId]
			if entries == nil then
				for _, c in mock._chats do
					if c.ChatId == chatId then
						entries = {}
					end
				end
			end
			if entries == nil then
				return failed(sched, "h7/not_found", "no stored chat " .. chatId)
			end
			local out = {}
			for i = math.max(1, #entries - n + 1), #entries do
				table.insert(out, copy(entries[i]))
			end
			return future(out)
		end)
	end
	local plainGet = inst.get
	function inst.get(name: string)
		local fresh = inst.services[name] == nil
		local service = plainGet(name)
		if fresh and name == "History" then
			extendHistory(service)
		end
		return service
	end

	inst.h7 = {
		GetService = function(_self, name)
			local key = KNOWN[string.lower(tostring(name))]
			if not key then
				error("h7/service_unknown: there is no service " .. tostring(name), 2)
			end
			if not declared[string.lower(key)] then
				error("h7/service_undeclared: " .. key .. " is not in plugin.toml [services]", 2)
			end
			local declined = h:_declined(key)
			if declined then
				error("h7/service_undeclared: " .. key .. " is left out: the user declined " .. declined, 2)
			end
			return inst.get(key)
		end,
		Self = {
			Name = PLUGIN,
			Version = manifest.version or "0.0.0",
			Tier = "unverified",
		},
		Root = newScope(sched),
		null = setmetatable({}, { __tostring = function()
			return "null"
		end }),
		About = function(_self)
			local about = { Version = "0.5.0-test", Channel = "test", System = "test", Os = "linux", Arch = "x64", Home = "/home/tester/.h7" }
			for k, v in h._about do
				about[k] = v
			end
			return about
		end,
		Array = function(_self, t)
			return t or {}
		end,
		Error = function(_self, code, vars)
			return h7error(PLUGIN .. "/" .. code, code, vars)
		end,
	}
	return inst
end

------------------------------------------------------------------------
-- Fake sessions and subagents

local SESSION_LIVE = {
	ChatId = false,
	Title = "",
	Name = false,
	Model = false,
	Mode = "default",
	Effort = false,
	State = "idle",
	Action = false,
	Asks = false,
	SinceMs = 0,
	Context = { Used = 0, Window = 0 },
	CostUsd = 0,
	Todos = {},
	Windows = 0,
	Limits = false,
	Queued = {},
	Goal = false,
}

local AGENT_LIVE = {
	State = "running",
	Action = false,
	EndedAtMs = false,
	Tools = 0,
	Tokens = 0,
	Todos = {},
	Result = false,
}

local function settable(obj, live, kind)
	function obj.Set(self, field, value)
		local v = live[field]
		if v == nil then
			error(kind .. " has no live field " .. tostring(field), 2)
		end
		v:Set(value)
		if self._changed then
			self._changed(field, value)
		end
	end
end

-- The backends a thread can change between in place.
local IN_PLACE = { claude = true, codex = true }

function H7TestHarness:Session(spec)
	assert(type(spec) == "table" and type(spec.Cwd) == "string", "Session needs { Cwd = ... }")
	local sched = self._sched
	local n = #self._sessions + 1
	local s = {
		Id = spec.Id or ("s" .. n),
		Cwd = spec.Cwd,
		Backend = spec.Backend or "claude",
		Background = spec.Background,
		Sent = {},
		Swaps = {},
		Chips = {},
		_chips = {},
		_entries = copy(spec.Transcript or {}),
		_rows = {},
	}
	local live = {}
	for field, default in SESSION_LIVE do
		local initial = spec[field]
		if initial == nil and default ~= false then
			initial = copy(default)
		end
		if field == "ChatId" and initial == nil then
			initial = "chat-" .. n
		elseif field == "ChatId" and initial == false then
			-- A new thread whose agent has not started: no chat yet.
			initial = nil
		end
		live[field] = state(sched, initial)
		s[field] = live[field]
	end
	settable(s, live, "a session")
	local owner = self
	-- A started plugin sees the change at once, as Observers in H7 would.
	function s._changed()
		if owner._instance then
			sched.settle()
		end
	end
	function s.Send(_self, text)
		table.insert(s.Sent, text)
		-- The message takes the chips that are not Sticky.
		for i = #s.Chips, 1, -1 do
			local entry = s.Chips[i]
			if not entry.Sticky then
				table.remove(s.Chips, i)
				local chip = s._chips[entry]
				if chip then
					chip.Sent:_fire()
				end
			end
		end
	end
	function s.Steer(_self, text)
		table.insert(s.Sent, text)
	end
	function s.Interrupt(_self)
		live.State:Set("idle")
	end
	function s.SetModel(_self, model)
		live.Model:Set(model)
	end
	function s.SetMode(_self, mode)
		live.Mode:Set(mode)
	end
	function s.SetEffort(_self, effort)
		live.Effort:Set(effort)
	end
	local harness = self
	-- As the hub's swap_backend: refused while the thread is not free, and
	-- for a backend that is off or cannot take over a thread.
	function s.Swap(_self, backend)
		if type(backend) ~= "string" or string.match(backend, "^%s*$") then
			error("h7/bad_argument: Swap needs a backend id", 2)
		end
		local why = nil
		local info = nil
		for _, b in harness.Backends._all do
			if b.Id == backend then
				info = b
			end
		end
		local at = live.State:Get()
		if backend == s.Backend then
			why = "the thread is on " .. backend .. " already"
		elseif not (IN_PLACE[backend] and IN_PLACE[s.Backend]) then
			why = "a thread changes its agent in place only between claude and codex"
		elseif not info or not info.Enabled then
			why = "Backend '" .. backend .. "' is disabled"
		elseif at == "busy" or at == "waiting" then
			why = "a turn is running"
		elseif #live.Queued:Get() > 0 then
			why = "a message is queued"
		end
		if why then
			return failed(sched, "h7/unavailable", why)
		end
		s.Backend = backend
		live.Limits:Set(nil)
		table.insert(s.Swaps, backend)
		return done(sched, true)
	end
	function s.AddAgent(_self, agentSpec)
		assert(type(agentSpec) == "table" and agentSpec.Id and agentSpec.Name, "AddAgent needs { Id, Name }")
		local agents = harness._agents[s.Id] or {}
		harness._agents[s.Id] = agents
		local a = {
			Id = agentSpec.Id,
			N = #agents + 1,
			Name = agentSpec.Name,
			Kind = agentSpec.Kind or "general-purpose",
			StartedAtMs = sched.now,
			Todo = agentSpec.Todo,
		}
		local alive = {}
		for field, default in AGENT_LIVE do
			local initial = agentSpec[field]
			if initial == nil and default ~= false then
				initial = copy(default)
			end
			alive[field] = state(sched, initial)
			a[field] = alive[field]
		end
		settable(a, alive, "a subagent")
		function a.Remove(_self)
			local at = table.find(agents, a)
			if at then
				table.remove(agents, at)
				refresh(harness)
				if harness._instance then
					sched.settle()
				end
			end
		end
		table.insert(agents, a)
		refresh(harness)
		if harness._instance then
			sched.settle()
		end
		return a
	end
	function s.Close(_self)
		local at = table.find(harness._sessions, s)
		if not at then
			return
		end
		table.remove(harness._sessions, at)
		harness._agents[s.Id] = nil
		refresh(harness)
		local inst = harness._instance
		if inst then
			inst.signals.Sessions.Closed:_fire(s)
			sched.settle()
		end
	end
	table.insert(self._sessions, s)
	return s
end

------------------------------------------------------------------------
-- Fake windows

local function matches(list, item): boolean
	if type(list) ~= "table" then
		return list == item
	end
	for _, x in list do
		if x == item then
			return true
		end
	end
	return false
end

local function baseRow(row): string
	if row.Kind == "user" then
		return "› " .. tostring(row.Text or "")
	elseif row.Kind == "tool" then
		local call = row.Tool or {}
		local verb = call.Verb or call.Name or "Tool"
		return if call.Target and call.Target ~= "" then verb .. " " .. call.Target else verb
	elseif row.Kind == "thinking" then
		return "Thinking"
	end
	return tostring(row.Text or "")
end

-- The scopes plugin.toml declares for service (its key in any case).
local function declaredScopes(service: string): { string }
	for key, decl in manifest.services or {} do
		if string.lower(key) == service and type(decl) == "table" then
			return decl.scopes or {}
		end
	end
	return {}
end

-- sessions read, declared or implied (drive, bypass).
local function readsSessions(): boolean
	for _, scope in declaredScopes("sessions") do
		if scope == "read" or scope == "drive" or scope == "bypass" then
			return true
		end
	end
	return false
end

--- Windows.Focused, as H7 picks it: the open window with the latest key
--- or command, a focused one (Focused) before one that lost the focus;
--- with no input yet, the one made last.
function H7TestHarness:_focusedWindow()
	local best, bestKey = nil, nil
	for i, w in self._windows do
		local key = { if w.Focused:Get() then 1 else 0, w._input or 0, i }
		local better = bestKey == nil
			or key[1] > bestKey[1]
			or (key[1] == bestKey[1] and (key[2] > bestKey[2] or (key[2] == bestKey[2] and key[3] > bestKey[3])))
		if better then
			best, bestKey = w, key
		end
	end
	return best
end

function H7TestHarness:Window(spec)
	spec = spec or {}
	local h = self
	local sched = self._sched
	-- Ids are never reused, closed windows' included.
	self._windowsMade = (self._windowsMade or 0) + 1
	local w = {
		Id = self._windowsMade,
		Client = { Kind = "tui", Name = "h7test", Version = "0" },
		Size = state(sched, { Columns = spec.Columns or 100, Rows = spec.Rows or 30 }),
		Session = state(sched, spec.Session),
		Focused = state(sched, true),
		IdleMs = state(sched, 0),
		Open = state(sched, true),
		Actions = {},
		Toasts = {},
		_fronts = {},
		_focus = nil,
	}

	local function ctx()
		return { use = use, now = sched.now }
	end
	local function width(): number
		return w.Size:Get().Columns
	end
	local function draw(rendered, cols): { string }
		return render.lines(ctx(), use(rendered), cols)
	end

	function w._close(_self, surface): boolean
		for i, front in w._fronts do
			if front.spec == surface then
				if front.scope then
					front.scope:Destroy()
				end
				table.remove(w._fronts, i)
				return true
			end
		end
		return false
	end

	-- The front surface's tree: Render runs once per open, as in H7, so a
	-- Value it makes (a selection) lasts while the surface is open.
	local function body(front)
		if not front.scope then
			front.scope = newScope(sched)
			front.body = front.spec.Render(front.scope, w, front.props)
		end
		return front.body
	end

	-- The first Table or List in a tree with a Selected value: what the
	-- arrows and Enter act on while a surface has focus.
	local function picker(node)
		node = use(node)
		if type(node) ~= "table" or not node._node then
			return nil
		end
		if (node._node == "Table" or node._node == "List") and node.props.Selected ~= nil then
			return node
		end
		for _, child in use(node.props.Children) or {} do
			local found = picker(child)
			if found then
				return found
			end
		end
		local content = node.props.Content
		return if content ~= nil then picker(content) else nil
	end

	-- The keys a List or Table takes in H7's TUI (clients/tui
	-- src/view/collections.ts, moveKey), and how far each moves.
	local MOVES = { up = -1, k = -1, down = 1, j = 1, pageup = "page-", pagedown = "page+", home = "home", ["end"] = "end" }

	-- Esc closes a float or screen, and any key closes a screen saver
	-- (ScreenSpec.AnyKeyCloses), before anything else sees the key (H7's
	-- TUI never hands Esc to a plugin's Keys). True when it closed.
	local function frontClose(front, key: string): boolean
		if key == "esc" or (front.kind == "screen" and front.spec.AnyKeyCloses == true) then
			if w:_close(front.spec) then
				front.openable.Closed:_fire(w)
			end
			return true
		end
		return false
	end

	-- A key none of the surface's Keys names, on the front surface's
	-- picker: its moves, and Enter on the selected row runs OnActivate.
	-- False when the picker leaves it: not a move or Enter, Enter with no
	-- row selected, a move in an empty picker.
	local function frontKey(front, key: string): boolean
		local move = MOVES[key]
		if move == nil and key ~= "enter" then
			return false
		end
		local node = picker(body(front))
		if not node then
			return false
		end
		local ids = {}
		for _, item in use(node.props.Rows or node.props.Items) or {} do
			item = use(item)
			if not item.Heading then
				table.insert(ids, item.Id)
			end
		end
		if #ids == 0 then
			return false
		end
		local selected = node.props.Selected
		local at = table.find(ids, selected:Get())
		if key == "enter" then
			if not at then
				return false
			end
			if node.props.OnActivate then
				sched.spawn(node.props.OnActivate, ids[at])
			end
			return true
		end
		local page = math.max(1, w.Size:Get().Rows - 6)
		local next
		if move == "home" then
			next = 1
		elseif move == "end" then
			next = #ids
		elseif not at then
			next = 1
		else
			local step = if move == "page-" then -page elseif move == "page+" then page else move :: number
			next = math.clamp(at + step, 1, #ids)
		end
		if next ~= at then
			selected:Set(ids[next])
		end
		return true
	end
	function w._isOpen(_self, surface): boolean
		for _, front in w._fronts do
			if front.spec == surface then
				return true
			end
		end
		return false
	end

	function w.OpenSession(_self, session)
		w.Session:Set(h.Workspace._session(session))
		table.insert(w.Actions, "session " .. session.Id)
	end
	function w.OpenAgent(_self, session, agentId, opts)
		local back = if opts and opts.Back then " back " .. opts.Back else ""
		table.insert(w.Actions, "agent " .. session.Id .. " " .. agentId .. back)
	end
	function w.Compose(_self, text)
		table.insert(w.Actions, "compose " .. text)
	end
	-- Without a cwd, the new chat starts in the thread's folder, as H7's does.
	function w.NewChat(_self, cwd)
		local session = w.Session:Get()
		table.insert(w.Actions, "new " .. (cwd or (session and session.Cwd) or ""))
	end
	function w.Resume(_self)
		table.insert(w.Actions, "resume")
	end
	-- A new thread on backend in session's folder, shown in the window, as
	-- the hub's switch_backend does; a backend Backends does not list or
	-- has turned off fails, and no thread is added.
	function w.SwitchBackend(_self, session, backend, opts)
		if type(backend) ~= "string" or string.match(backend, "^%s*$") then
			error("h7/bad_argument: SwitchBackend needs a backend id", 2)
		end
		local info = nil
		for _, b in h.Backends._all do
			if b.Id == backend then
				info = b
			end
		end
		if not info then
			error("h7/unavailable: Unknown backend '" .. backend .. "'", 2)
		elseif not info.Enabled then
			error("h7/unavailable: Backend '" .. backend .. "' is disabled or misconfigured", 2)
		end
		local name = if opts then opts.Name else nil
		local made = h:Session({ Cwd = session.Cwd, Backend = backend, Name = name, Title = name or "" })
		w.Session:Set(made)
		table.insert(w.Actions, "switch " .. session.Id .. " " .. backend .. " " .. made.Id)
	end
	function w.Resize(_self, columns, rows)
		w.Size:Set({ Columns = columns, Rows = rows })
	end

	function w.Bar(_self, bar)
		local inst = h._instance
		if not inst then
			return ""
		end
		local segments = {}
		for i, seg in inst.segments do
			if seg.Bar == bar then
				table.insert(segments, { seg = seg, i = i })
			end
		end
		table.sort(segments, function(a, b)
			local oa, ob = a.seg.Order or 0, b.seg.Order or 0
			return if oa == ob then a.i < b.i else oa < ob
		end)
		local parts = {}
		for _, item in segments do
			local scope = newScope(sched)
			local text = table.concat(draw(item.seg.Render(scope, w), math.huge), " ")
			scope:Destroy()
			if text ~= "" then
				table.insert(parts, text)
			end
		end
		return table.concat(parts, "  ")
	end

	local function decorationsFor(row)
		local inst = h._instance
		local out = {}
		if not inst then
			return out
		end
		for _, deco in inst.decorations do
			local kindOk = matches(deco.Rows, row.Kind)
			local toolOk = deco.ToolKinds == nil or (row.Tool ~= nil and matches(deco.ToolKinds, row.Tool.Kind))
			if kindOk and toolOk then
				table.insert(out, deco)
			end
		end
		return out
	end

	-- A ChatRow as H7 hands it to a decoration (rows.rs row_value): Id,
	-- Kind, Session, AgentId and Live for every plugin; Tool and Result
	-- (tool rows) and Thinking only with sessions read, without which
	-- Session is a table with only its Id.
	local function rowView(row)
		local reads = h:_holds("sessions", "read")
		local s = row.Session
		if row._live == nil then
			row._live = row.Live or state(sched, false)
		end
		local view = {
			Id = row.Id,
			Kind = row.Kind,
			Session = if reads then s else { Id = s.Id },
			AgentId = row.AgentId,
			Live = row._live,
		}
		if reads and row.Kind == "tool" then
			view.Tool, view.Result = row.Tool, row.Result
		elseif reads and row.Kind == "thinking" then
			view.Thinking = row.Thinking
		end
		return view
	end

	local function rowLines(row): { string }
		local cols = width()
		if row.Kind == "custom" then
			local scope = newScope(sched)
			local lines = draw(row._spec.Render(scope, w), cols)
			scope:Destroy()
			return lines
		end
		local base = { baseRow(row) }
		local lines = base
		local label, gutter, below = {}, {}, {}
		local replaced = false
		for _, deco in decorationsFor(row) do
			local scope = newScope(sched)
			local drawn = draw(deco.Render(scope, rowView(row), w), cols)
			scope:Destroy()
			if #drawn > 0 then
				if deco.Place == "replace" and not replaced then
					lines, replaced = drawn, true
				elseif deco.Place == "below" then
					for _, line in drawn do
						table.insert(below, line)
					end
				elseif deco.Place == "label" then
					table.insert(label, drawn[1])
				elseif deco.Place == "gutter" then
					table.insert(gutter, drawn[1])
				end
			end
		end
		lines = table.clone(lines)
		if #label > 0 then
			lines[1] ..= "  " .. table.concat(label, " ")
		end
		if #gutter > 0 then
			lines[1] = table.concat(gutter, " ") .. " " .. lines[1]
		end
		for _, line in below do
			table.insert(lines, line)
		end
		return lines
	end

	function w.Transcript(_self)
		local session = w.Session:Get()
		if not session then
			return ""
		end
		local out = {}
		for _, row in session._rows do
			for _, line in rowLines(row) do
				table.insert(out, line)
			end
		end
		return table.concat(out, "\n")
	end

	function w.Front(_self)
		local front = w._fronts[#w._fronts]
		if not front then
			return ""
		end
		local spec = front.spec
		local node = {
			_node = "Box",
			props = {
				Border = if front.kind == "screen" then nil else "round",
				Title = spec.Title,
				Right = spec.Right,
				Footer = spec.Footer,
				Width = spec.Width,
				Children = { use(body(front)) },
			},
		}
		return table.concat(draw(node, width()), "\n")
	end

	-- The first visible TextField in a node tree, depth first.
	local function textField(node)
		node = use(node)
		if type(node) ~= "table" or not node._node or use(node.props.Visible) == false then
			return nil
		end
		if node._node == "TextField" then
			return node
		end
		for _, key in { "Children", "Content", "Fields" } do
			local inner = use(node.props[key])
			if type(inner) == "table" and inner._node then
				inner = { inner }
			end
			for _, child in if type(inner) == "table" then inner else {} do
				local found = textField(child)
				if found then
					return found
				end
			end
		end
		return nil
	end

	function w.Type(_self, text)
		local front = w._fronts[#w._fronts]
		if not front then
			error("Type needs an open float or screen", 2)
		end
		local scope = newScope(sched)
		local field = textField(front.spec.Render(scope, w, front.props))
		scope:Destroy()
		if not field then
			error("no text field to type in", 2)
		end
		local value = field.props.Value
		value:Set((use(value) or "") .. text)
		sched.settle()
	end

	-- The first visible node in a tree that test(node) accepts, depth first.
	local function findNode(node, test)
		node = use(node)
		if type(node) ~= "table" or not node._node or use(node.props.Visible) == false then
			return nil
		end
		if test(node) then
			return node
		end
		for _, key in { "Children", "Content", "Fields" } do
			local inner = use(node.props[key])
			if type(inner) == "table" and inner._node then
				inner = { inner }
			end
			for _, child in if type(inner) == "table" then inner else {} do
				local found = findNode(child, test)
				if found then
					return found
				end
			end
		end
		return nil
	end

	-- Run fn on the top-most front's tree, rendered once.
	local function withFront(what, fn)
		local front = w._fronts[#w._fronts]
		if not front then
			error(what .. " needs an open float or screen", 3)
		end
		local scope = newScope(sched)
		local ok, err = pcall(fn, front.spec.Render(scope, w, front.props))
		scope:Destroy()
		if not ok then
			error(err, 3)
		end
	end

	local FIELDS = { TextField = true, NumberField = true, Toggle = true, Select = true }

	function w.Fill(_self, label, value)
		withFront("Fill", function(tree)
			local field = findNode(tree, function(node)
				return FIELDS[node._node] and node.props.Label == label
			end)
			if not field then
				error("no field " .. tostring(label) .. " to fill", 0)
			end
			field.props.Value:Set(value)
		end)
		sched.settle()
	end

	function w.Submit(_self)
		local form
		withFront("Submit", function(tree)
			form = findNode(tree, function(node)
				return node._node == "Form"
			end)
			if not form then
				error("no form to submit", 0)
			end
		end)
		sched.spawn(form.props.OnSubmit)
		sched.settle()
	end

	function w.Screen(self)
		local parts = {}
		for _, text in { self:Bar("top"), self:Transcript(), self:Front(), self:Bar("status") } do
			if text ~= "" then
				table.insert(parts, text)
			end
		end
		return table.concat(parts, "\n")
	end

	function w.FocusRow(_self, rowId)
		local session = w.Session:Get()
		for _, row in if session then session._rows else {} do
			if row.Id == rowId then
				w._focus = row
				return
			end
		end
		error("no row " .. tostring(rowId) .. " in this window's transcript", 2)
	end

	-- The focused row, or nil once it left the transcript (removed through
	-- its handle, dropped by Restart, or the window moved to another session).
	local function focused()
		local row = w._focus
		local session = w.Session:Get()
		if row and not (session and table.find(session._rows, row)) then
			w._focus = nil
			return nil
		end
		return row
	end

	local function invocation(args)
		local row = focused()
		return { Window = w, Session = w.Session:Get(), Args = args or "", Row = if row then rowView(row) else nil }
	end

	-- A key's or command's Run, marked as invoked in this window while it
	-- runs: Clipboard:Read reads only then. H7 calls a Run, as it does
	-- IdleSpec.Run, rather than starting a task, so neither can wait;
	-- only the user's key or command lets it read the clipboard.
	local function called(run, invoke: boolean)
		return function(...)
			local co = coroutine.running()
			sched.sync[co] = true
			if invoke then
				sched.invoked = { window = w, co = co }
			end
			return run(...)
		end
	end
	local function invoked(run)
		return called(run, true)
	end

	function w.Idle(_self)
		local inst = h._instance
		local spec = inst and inst.idle
		if not spec then
			error("nothing waits for this window to idle", 2)
		end
		sched.spawn(called(spec.Run, false), invocation(""))
		sched.settle()
	end

	function w.Press(_self, key)
		local inst = h._instance
		local front = w._fronts[#w._fronts]
		-- As in H7 (clients/tui surfaceKey): Esc closes the surface; a key
		-- its Keys name runs there, before its nodes see it; then its
		-- picker takes its moves and Enter. A surface with the focus takes
		-- every key: one nothing there takes runs its plugin's own binding
		-- of that key (a Toggle closes on the key that opened it), or
		-- nothing.
		local surface = front ~= nil and front.spec.Focus ~= false
		if surface then
			if frontClose(front, key) then
				sched.settle()
				return
			end
			local k = if front.spec.Keys then front.spec.Keys[key] else nil
			if k then
				sched.spawn(k.Run, w)
				sched.settle()
				return
			end
			if frontKey(front, key) then
				sched.settle()
				return
			end
		end
		local row = focused()
		if key == "enter" and row and inst and not surface then
			for _, deco in decorationsFor(row) do
				if deco.OnActivate then
					sched.spawn(deco.OnActivate, rowView(row), w)
					sched.settle()
					return
				end
			end
		end
		-- Keys as H7 binds them (Input:Map keeps plugin.toml's); a surface
		-- key never comes through the window, as clients never get one.
		for _, spec in if inst then inst.keys else {} do
			for _, bound in if spec.Mode == "surface" then {} else spec.Keys do
				if bound == key then
					sched.spawn(invoked(spec.Run), invocation(""))
					sched.settle()
					return
				end
			end
		end
		if surface then
			return
		end
		error("nothing handles " .. tostring(key) .. " here", 2)
	end

	function w.Command(_self, line)
		local text = string.gsub(line, "^%s*/?", "")
		local name, args = string.match(text, "^(%S+)%s*(.-)%s*$")
		local spec = name and h._instance and h._instance.commands[name]
		if not spec then
			error("unknown command /" .. tostring(name), 2)
		end
		sched.spawn(invoked(spec.Run), invocation(args))
		sched.settle()
	end

	-- A key or command makes this the focused window (Windows.Focused),
	-- and its IdleMs 0, as the window's input reports do in H7.
	for _, name in { "Press", "Command" } do
		local run = w[name]
		w[name] = function(self_, ...)
			h._inputs = (h._inputs or 0) + 1
			w._input = h._inputs
			w.IdleMs:Set(0)
			return run(self_, ...)
		end
	end

	-- Plugin code (a task the harness runs) gets the Session only with
	-- sessions read, and nil once the window closed, as in H7. The test
	-- reading it is the user and always sees it.
	local session = w.Session._get
	w.Session._get = function()
		if sched.current ~= nil and (not w.Open:Get() or not readsSessions()) then
			return nil
		end
		return session()
	end
	-- The thread it shows, whoever asks (the harness's own lookups).
	w._shown = session

	-- Plugin code calling a drive method is checked as H7 checks it: the
	-- drive scope, a Session from Sessions, and NewChat's folder. On a
	-- closed window they do nothing. The test calling them is the user.
	local function checkDrive(name: string, arg)
		if not table.find(declaredScopes("windows"), "drive") then
			error("h7/scope_denied: " .. PLUGIN .. " needs the drive scope of Windows: add it to [services] windows in plugin.toml", 3)
		end
		if name == "OpenSession" or name == "OpenAgent" then
			local ws = rawget(h, "Workspace")
			local real = if type(ws) == "table" and ws._session then ws._session(arg) else arg
			if type(real) ~= "table" or real._rows == nil then
				error("h7/bad_argument: expects a Session", 3)
			end
		elseif name == "NewChat" and arg ~= nil then
			local want = keyOf(tostring(arg))
			for _, s in h._sessions do
				if s.State:Get() ~= "ended" and keyOf(s.Cwd) == want then
					return
				end
			end
			error("h7/unavailable: " .. tostring(arg) .. " is not the folder of an open thread: a new chat elsewhere needs the user to confirm the folder, which no client offers yet", 3)
		elseif name == "NewChat" and session() == nil then
			error("h7/unavailable: the window shows no thread, so a folder is needed", 3)
		end
	end
	for _, name in { "OpenSession", "OpenAgent", "Compose", "NewChat", "Resume" } do
		local run = w[name]
		w[name] = function(self_, arg, ...)
			if not w.Open:Get() then
				return
			end
			if sched.current ~= nil then
				checkDrive(name, arg)
			end
			return run(self_, arg, ...)
		end
	end

	-- Close the window, as the user would: it leaves Windows.All, Get and
	-- Showing, its Open turns false, and Windows.Closed fires.
	function w.Close(_self)
		if h:_closeWindow(w) then
			local inst = h._instance
			if inst then
				inst.signals.Windows.Closed:_fire(w)
			end
			sched.settle()
		end
	end

	table.insert(self._windows, w)
	-- A window made once the plugin runs: Windows.Opened fires.
	local inst = self._instance
	if inst then
		inst.signals.Windows.Opened:_fire(w)
		sched.settle()
	end
	return w
end

--- Takes w off the open windows: false if it was closed already.
function H7TestHarness:_closeWindow(w): boolean
	local at = table.find(self._windows, w)
	if not at then
		return false
	end
	table.remove(self._windows, at)
	w.Open:Set(false)
	w.Focused:Set(false)
	return true
end

------------------------------------------------------------------------
-- Firing signals

local ADDS_ROW = {
	UserSent = function(s, msg)
		local id = msg.Id or ("u" .. #s._entries + 1)
		table.insert(s._entries, { Type = "user", Id = id, Text = msg.Text or "", AtMs = msg.AtMs })
		table.insert(s._rows, { Id = id, Kind = "user", Session = s, Text = msg.Text or "" })
	end,
	TextFinished = function(s, block)
		table.insert(s._entries, { Type = "text", Id = block.Id, Text = block.Text, AtMs = block.AtMs })
		table.insert(s._rows, { Id = block.Id, Kind = "assistant", Session = s, Text = block.Text })
	end,
	ThinkingFinished = function(s, block)
		table.insert(s._rows, { Id = block.Id, Kind = "thinking", Session = s, Thinking = block })
	end,
}

function H7TestHarness:_sideEffects(service, signal, args)
	if service == "Windows" and signal == "Closed" then
		local w = args[1]
		if type(w) ~= "table" or w.Close == nil then
			error("Windows.Closed needs a window from h:Window as its first argument", 3)
		end
		self:_closeWindow(w)
		return
	end
	if service ~= "Sessions" then
		return
	end
	local s = args[1]
	if type(s) ~= "table" or not s._rows then
		error("Sessions." .. signal .. " needs a session from h:Session as its first argument", 3)
	end
	local sched = self._sched
	local add = ADDS_ROW[signal]
	if add then
		add(s, args[2] or {})
	elseif signal == "ToolCalled" then
		local call = args[2] or {}
		table.insert(s._entries, { Type = "tool", Id = call.Id, Call = copy(call) })
		table.insert(s._rows, {
			Id = call.Id,
			Kind = "tool",
			Session = s,
			Tool = call,
			AgentId = if call.Kind == "agent" then call.Id else nil,
			Result = state(sched, nil),
			Live = state(sched, true),
		})
	elseif signal == "ToolFinished" then
		local call, result = args[2] or {}, args[3]
		for _, row in s._rows do
			if row.Id == call.Id and row.Result then
				row.Result:Set(result)
				row.Live:Set(false)
			end
		end
		for _, entry in s._entries do
			if entry.Type == "tool" and entry.Id == call.Id then
				entry.Result = copy(result)
			end
		end
	elseif signal == "TurnStarted" then
		s.State:Set("busy")
	elseif signal == "TurnEnded" then
		s.State:Set("idle")
	elseif signal == "Ended" then
		s.State:Set("ended")
	elseif signal == "Closed" then
		local at = table.find(self._sessions, s)
		if at then
			table.remove(self._sessions, at)
		end
	end
end

function H7TestHarness:Fire(name: string, ...)
	local service, signal = string.match(tostring(name), "^(%a+)%.(%a+)$")
	local known = service and SIGNALS[service]
	if not known or not table.find(known, signal) then
		error("no signal " .. tostring(name) .. " (use Service.Signal, e.g. Sessions.TurnEnded)", 2)
	end
	local args = table.pack(...)
	self:_sideEffects(service, signal, args)
	local inst = self._instance
	if inst then
		inst.signals[service][signal]:_fire(table.unpack(args, 1, args.n))
	end
	self._sched.settle()
end

------------------------------------------------------------------------
-- Approvals waiting for an answer

local function setPending(h, list)
	h._pending:Set(list)
	if h._instance then
		h._sched.settle()
	end
end

function H7TestHarness:Approval(session, spec)
	assert(type(session) == "table" and session._rows, "Approval needs a session from h:Session")
	spec = spec or {}
	local tool = spec.Tool or {}
	local n = #self._pending:Get() + 1
	local p = {
		Id = spec.Id or ("approval-" .. n),
		Session = session,
		Tool = {
			Id = tool.Id or ("toolu_a" .. n),
			Name = tool.Name or "Bash",
			Kind = tool.Kind or "run",
			Verb = tool.Verb or "Run",
			Target = tool.Target or "",
			Subjects = tool.Subjects or {},
			Input = tool.Input or {},
			AtMs = self._sched.now,
		},
		AgentId = spec.AgentId,
		SinceMs = self._sched.now,
		Seen = spec.Seen == true,
	}
	local list = table.clone(self._pending:Get())
	table.insert(list, p)
	self._pending:Set(list)
	local inst = self._instance
	if inst then
		inst.signals.Approvals.Requested:_fire(p)
	end
	self._sched.settle()
	return p
end

function H7TestHarness:SeeApproval(p)
	p.Seen = true
	setPending(self, table.clone(self._pending:Get()))
end

function H7TestHarness:ResolveApproval(p, how)
	local list = {}
	for _, x in self._pending:Get() do
		if x ~= p then
			table.insert(list, x)
		end
	end
	self._pending:Set(list)
	local inst = self._instance
	if inst then
		inst.signals.Approvals.Resolved:_fire(p, how or "allowed")
	end
	self._sched.settle()
end

------------------------------------------------------------------------
-- Settings, chats, stores, lifecycle

function H7TestHarness:SetSetting(key: string, value, folder: string?)
	settingValid(key, settingDecl(key), value)
	local inst = self._instance
	-- Pairs, so an old nil value is kept too.
	local before = {}
	for _, held in if inst then inst.settingValues else {} do
		if held.key == key then
			table.insert(before, { held = held, old = held.value:Get() })
		end
	end
	if folder then
		self._folderSettings[folder] = self._folderSettings[folder] or {}
		self._folderSettings[folder][key] = value
	else
		self._settings[key] = value
	end
	if inst and inst.services.Settings then
		inst.signals.Settings.Changed:_fire(key)
		for _, b in before do
			local new = b.held.value:Get()
			if not H7TestHarness._equal(b.old, new) then
				b.held.value.Changed:_fire(new)
			end
		end
		self._sched.settle()
	end
end

--- A secret setting's value, as the user would enter it (nil unsets it):
--- Secrets:Get then hands out a Secret, and Net sends the value in its
--- place. Only a secret = true setting of plugin.toml has one.
function H7TestHarness:SetSecret(key: string, value: string?)
	local decl = (manifest.settings or {})[key]
	if type(decl) ~= "table" or decl.secret ~= true then
		error(string.format('%s has no secret setting "%s": declare it with secret = true in plugin.toml', PLUGIN, tostring(key)), 2)
	end
	if value ~= nil and type(value) ~= "string" then
		error("a secret's value is a string, not " .. typeof(value), 2)
	end
	self._secrets[key] = value
end

------------------------------------------------------------------------
-- Approvals

-- How long a narrower may run, as core's gate deadline (gate.rs).
local NARROW_MS = 250

-- A tool's kind and verb, and the input field of its target, as core's
-- canonical view gives them (h7-server services/approvals.rs ToolCall::of).
local TOOLS = {
	Bash = { "run", "Run", "command" },
	PowerShell = { "run", "Run", "command" },
	Read = { "look", "Read", "file_path" },
	Grep = { "look", "Search", "pattern" },
	Glob = { "look", "Search", "pattern" },
	Edit = { "edit", "Edit", "file_path" },
	MultiEdit = { "edit", "Edit", "file_path" },
	NotebookEdit = { "edit", "Edit", "notebook_path" },
	Write = { "create", "Write", "file_path" },
	WebFetch = { "web", "Fetch", "url" },
	WebSearch = { "web", "Search", "query" },
	Task = { "agent", "Task", "description" },
	Agent = { "agent", "Task", "description" },
	Skill = { "agent", "Skill", "skill" },
	TodoWrite = { "plan", "Plan" },
	ExitPlanMode = { "plan", "Plan" },
}

local FILE_TOOLS = { Read = true, Edit = true, MultiEdit = true, Write = true, NotebookEdit = true }

-- What approval patterns match (Sessions' ToolCall.Subjects): a command,
-- then each part of it; a file tool's path with `\` read as `/`; a web
-- fetch's host, lowercased. The harness runs as Linux: no lowercased paths.
local function subjects(name: string, input): { string }
	if type(input) ~= "table" then
		return {}
	end
	if (name == "Bash" or name == "PowerShell") and type(input.command) == "string" then
		local all = { input.command }
		for part in string.gmatch(input.command, "[^;&|\n]+") do
			local trimmed = string.match(part, "^%s*(.-)%s*$")
			if trimmed ~= "" and trimmed ~= input.command then
				table.insert(all, trimmed)
			end
		end
		return all
	end
	if FILE_TOOLS[name] then
		local file = if name == "NotebookEdit" then input.notebook_path else input.file_path
		if type(file) ~= "string" then
			return {}
		end
		return { (string.gsub(file, "\\", "/")) }
	end
	if name == "WebFetch" and type(input.url) == "string" then
		local host = string.match(input.url, "^%a[%w+.%-]*://([^/?#]+)")
		if host then
			host = string.gsub(host, "^.*@", "")
			host = string.gsub(host, ":%d+$", "")
			return { string.lower(host) }
		end
	end
	return {}
end

-- The request as core sends it: a test may give only Tool.Name and
-- Tool.Input.
local function approvalRequest(req)
	req = copy(req or {})
	local tool = req.Tool or {}
	req.Tool = tool
	local name = tostring(tool.Name or "")
	tool.Name = name
	tool.Input = if tool.Input == nil then {} else tool.Input
	local known = TOOLS[name]
	local kind = if known then known[1] elseif string.sub(name, 1, 5) == "mcp__" then "mcp" else "other"
	tool.Kind = tool.Kind or kind
	tool.Verb = tool.Verb or (if known then known[2] else name)
	if tool.Target == nil then
		local field = known and known[3]
		local value = field and type(tool.Input) == "table" and tool.Input[field]
		tool.Target = if type(value) == "string" then (string.match(value, "^[^\n]*")) else ""
	end
	tool.Subjects = tool.Subjects or subjects(name, tool.Input)
	tool.Id = tool.Id or "call-1"
	tool.AtMs = tool.AtMs or 0
	req.Id = req.Id or "approval-1"
	req.Offer = req.Offer or { "session", "folder", "global" }
	return req
end

local VERDICTS = { ask = true, deny = true }
-- A deny's reason is cut to this many characters (approvals.rs MAX_REASON).
local MAX_REASON = 500
local SCOPES = { session = true, folder = true, global = true }

-- The narrower's answer as the host checks it (approvals.rs `checked`):
-- nil passes, anything else that is not a Verdict asks.
local function checkedVerdict(v)
	if v == nil then
		return true, nil
	end
	if type(v) ~= "table" then
		return false
	end
	if v.Verdict ~= nil and not VERDICTS[v.Verdict] then
		return false
	end
	if v.Reason ~= nil and type(v.Reason) ~= "string" then
		return false
	end
	if v.Offer ~= nil then
		if type(v.Offer) ~= "table" then
			return false
		end
		for _, scope in v.Offer do
			if not SCOPES[scope] then
				return false
			end
		end
	end
	return true, copy(v)
end

function H7TestHarness:Approve(req)
	local inst = self._instance
	local narrower = inst and inst.narrower
	if not narrower then
		return nil
	end
	-- It runs as core runs it: at once, with no yield, within the deadline.
	local ok, answer = native.within(NARROW_MS, narrower.fn, approvalRequest(req))
	if not ok then
		return { Verdict = "ask" }
	end
	local valid, verdict = checkedVerdict(answer)
	if not valid then
		return { Verdict = "ask" }
	end
	if verdict == nil then
		return nil
	end
	-- What the gate takes, as approvals.rs `checked` builds it: a deny's
	-- Reason trimmed, at most 500 characters, else "no reason given"; an
	-- Offer only of the scopes core offered ({} hides the offer); no
	-- Verdict and no Offer is a pass.
	local out = {}
	if verdict.Verdict == "deny" then
		local reason = if type(verdict.Reason) == "string" then string.match(verdict.Reason, "^%s*(.-)%s*$") else ""
		if reason == "" then
			reason = "no reason given"
		elseif (utf8.len(reason) or #reason) > MAX_REASON then
			reason = string.sub(reason, 1, (utf8.offset(reason, MAX_REASON + 1) or #reason + 1) - 1)
		end
		out.Verdict, out.Reason = "deny", reason
	elseif verdict.Verdict == "ask" then
		out.Verdict = "ask"
	end
	if verdict.Offer ~= nil then
		local offered = approvalRequest(req).Offer
		local kept = {}
		for _, scope in verdict.Offer do
			if table.find(offered, scope) then
				table.insert(kept, scope)
			end
		end
		out.Offer = kept
	end
	if out.Verdict == nil and out.Offer == nil then
		return nil
	end
	return out
end

function H7TestHarness:Narrowing(): boolean
	local inst = self._instance
	return inst ~= nil and inst.narrower ~= nil
end

function H7TestHarness:RenameAsUser(session, name: string)
	local cid = session.ChatId:Get()
	assert(cid ~= nil, "RenameAsUser needs a session with a chat")
	self._chats[cid] = self._chats[cid] or {}
	self._chats[cid].Name, self._chats[cid].NamedBy = name, "user"
	session.Name:Set(name)
	-- Changed fires for a rename by anyone, as on the real host.
	local inst = self._instance
	if inst and inst.services.Chat then
		inst.signals.Chat.Changed:_fire(inst.chatInfo(session))
		self._sched.settle()
	end
end

function H7TestHarness:NameOf(session): string?
	local cid = session.ChatId:Get()
	local chat = cid and self._chats[cid]
	return chat and chat.Name
end

function H7TestHarness:PinnedOf(session): boolean
	local cid = session.ChatId:Get()
	local chat = cid and self._chats[cid]
	return chat ~= nil and chat.Pinned == true
end

--- Theme.Reduced: the user asked for reduced motion (as the client
--- saying so does: h.Theme:SetClientReduced).
function H7TestHarness:SetReduced(on: boolean)
	self.Theme:SetClientReduced(on)
end

--- The working line's words UI:SetWorkingWords set last, and its options.
function H7TestHarness:WorkingWords()
	return self._workingWords, self._workingWordsOpts
end

--- The plugin's exports as a consumer gets them: functions return
--- Futures, live values stay live, data is copied.
function H7TestHarness:Exported()
	local api = self._exported
	assert(api ~= nil, "the plugin exported nothing (Plugins:Export)")
	local sched = self._sched
	local out = {}
	for key, v in api do
		if type(v) == "function" then
			out[key] = function(...)
				local args = table.pack(...)
				local f = newFuture(sched)
				sched.spawn(function()
					f:_settle(copy(v(table.unpack(args, 1, args.n))), nil)
				end)
				sched.settle()
				return f
			end
		elseif isValue(v) then
			out[key] = v
		else
			out[key] = copy(v)
		end
	end
	return out
end

--- Fields h7:About() gives instead of the test defaults (Home, Os...).
function H7TestHarness:SetAbout(fields)
	for k, v in fields do
		self._about[k] = v
	end
end

function H7TestHarness:Bind(action: string, keys: { string })
	assert(type(action) == "string" and type(keys) == "table", "Bind needs an action id and its keys")
	self._bound[action] = table.clone(keys)
	self._sched.settle()
end

function H7TestHarness:Provide(plugin: string, api)
	assert(type(plugin) == "string" and type(api) == "table", "Provide needs a plugin name and its exports")
	self._provided[plugin] = api
end

function H7TestHarness:Store(name: string)
	return copy(self:_store(name).data)
end

--- Seed a store as an older version wrote it, to test migrations.
function H7TestHarness:SetStore(name: string, version: number, contents)
	storeDecl(name)
	self._stores[name] = { version = version, data = copy(contents or {}) }
end

-- A handler's result as the agent gets it: exactly one of Text (a
-- string), Json or Error (a string); anything else is the server's
-- h7/tool_output error.
local function toolOutput(result)
	local bad = { Error = "h7/tool_output: return one of Text, Json or Error" }
	if type(result) ~= "table" then
		return bad
	end
	local key, value = next(result)
	if key == nil or next(result, key) ~= nil then
		return bad
	end
	if (key == "Text" or key == "Error") and type(value) == "string" then
		return { [key] = value }
	elseif key == "Json" then
		return { Json = copy(value) }
	end
	return bad
end

function H7TestHarness:CallTool(name: string, input, session)
	local inst = self._instance
	local spec = inst and inst.tools[name]
	if not spec then
		error("no tool " .. tostring(name) .. " is registered (Tools:Register)", 2)
	end
	self._toolCalls += 1
	local cx = {
		Session = session or self:Session({ Cwd = "/home/tester/project" }),
		CallId = "call" .. self._toolCalls,
	}
	local signal = inst.signals.Tools and inst.signals.Tools.Called
	if signal then
		signal:_fire(cx, name, "allowed")
	end
	local result
	self._sched.spawnAs(inst, function()
		result = toolOutput(spec.Handler(copy(input), cx))
	end)
	self._sched.settle()
	if result == nil then
		error(`the tool {name} did not finish: it waits on the clock (h.Clock:Advance) or a mock`, 2)
	end
	return result
end

--- What `item` of Grant or Deny names: "service", "param" or "scope", with
--- its service's key. Raises for one plugin.toml does not declare.
local function grantItem(item: string, level: number): (string, string)
	local key, sub = string.match(tostring(item), "^([%w_]+)%.([%w_]+)$")
	key = string.lower(key or tostring(item))
	local decl
	for k, d in manifest.services or {} do
		if string.lower(k) == key then
			decl = d
		end
	end
	if decl ~= nil and sub == nil and not string.find(tostring(item), ".", 1, true) then
		return "service", key
	end
	if decl ~= nil and sub ~= nil and type(decl) == "table" then
		if sub ~= "version" and sub ~= "why" and sub ~= "scopes" and decl[sub] ~= nil then
			return "param", key
		end
		if table.find(decl.scopes or {}, sub) then
			return "scope", key
		end
	end
	error("H7Test: " .. tostring(item) .. " is not declared in plugin.toml [services]", level + 1)
end

-- What each scope implies, as apis/*/service.toml has it: H7's grant adds
-- these to the scopes the manifest declares (h7-api Grant::declare).
local IMPLIES = {
	agents = { start = { "read" } },
	approvals = { narrow = { "observe" } },
	chat = { write = { "read" } },
	git = { write = { "read" } },
	history = { read = { "usage" } },
	sessions = { drive = { "read" }, bypass = { "drive" } },
}
-- The services whose mocks check named scopes with H7TestHarness:_require,
-- so H7Test:Deny may name one of their scopes.
local CHECKS_SCOPES = { history = true }

--- Whether the plugin holds scope of the service with key: one plugin.toml
--- declares, or one a declared scope implies, less those Deny refused, as
--- consent.rs grant() builds it.
function H7TestHarness:_holds(key: string, scope: string): boolean
	local decl
	for k, d in manifest.services or {} do
		if string.lower(k) == key then
			decl = d
		end
	end
	local refused = (self._deniedScopes or {})[key] or {}
	local todo = {}
	for _, s in (if type(decl) == "table" then decl.scopes else nil) or {} do
		if not refused[s] then
			table.insert(todo, s)
		end
	end
	local seen = {}
	while #todo > 0 do
		local s = table.remove(todo)
		if s == scope then
			return true
		end
		if not seen[s] then
			seen[s] = true
			for _, more in (IMPLIES[key] or {})[s] or {} do
				table.insert(todo, more)
			end
		end
	end
	return false
end

--- Raise h7/scope_denied unless the plugin holds the scope, with the
--- message api::Grant::require gives in H7. level as for error().
function H7TestHarness:_require(service: string, scope: string, level: number)
	local key = string.lower(service)
	if not self:_holds(key, scope) then
		error(
			"h7/scope_denied: "
				.. PLUGIN
				.. " needs the "
				.. scope
				.. " scope of "
				.. service
				.. ": add it to [services] "
				.. key
				.. " in plugin.toml",
			level + 1
		)
	end
end

--- The item the user declined that leaves service name out, if any.
function H7TestHarness:_declined(name: string): string?
	local key = string.lower(name)
	for item in self._denied or {} do
		if item == key or string.sub(item, 1, #key + 1) == key .. "." then
			return item
		end
	end
	return nil
end

function H7TestHarness:Grant(item: string)
	local kind, key = grantItem(item, 2)
	self._denied = self._denied or {}
	for denied in self._denied do
		if denied == string.lower(item) or (kind == "service" and string.sub(denied, 1, #key + 1) == key .. ".") then
			self._denied[denied] = nil
		end
	end
	local scopes = (self._deniedScopes or {})[key]
	if scopes and kind == "service" then
		self._deniedScopes[key] = nil
	elseif scopes and kind == "scope" then
		scopes[string.match(tostring(item), "%.([%w_]+)$")] = nil
	end
end

function H7TestHarness:Deny(item: string)
	local kind, key = grantItem(item, 2)
	if kind == "scope" then
		if not CHECKS_SCOPES[key] then
			error(
				"H7Test:Deny("
					.. item
					.. "): the harness's mocks do not check named scopes yet, except History's; deny the service ("
					.. key
					.. ") instead",
				2
			)
		end
		-- As a user who declined the scope: the service stays, and what
		-- needs the scope fails with h7/scope_denied (unless another
		-- granted scope implies it).
		self._deniedScopes = self._deniedScopes or {}
		self._deniedScopes[key] = self._deniedScopes[key] or {}
		self._deniedScopes[key][string.match(tostring(item), "%.([%w_]+)$")] = true
		return
	end
	self._denied = self._denied or {}
	self._denied[string.lower(item)] = true
end

function H7TestHarness:Start()
	if self._instance then
		error("the plugin is already started (Restart reloads it)", 2)
	end
	local inst = newInstance(self)
	self._instance = inst
	self._sched.active = inst
	local env = setmetatable({ h7 = inst.h7 }, { __index = globals })
	env.require = requirer(env, "src/init.luau")
	local chunk = native.load("", "./src/init", env)
	-- H7 runs init.luau as the file loads, not as a task: Await and Wait
	-- there raise h7/not_async.
	local sched = self._sched
	local outer = sched.current
	sched.current = inst
	local ok, err = pcall(chunk)
	sched.current = outer
	if not ok then
		table.insert(sched.errors, if type(err) == "table" then tostring(err.code) .. ": " .. tostring(err.message) else tostring(err))
	end
	sched.settle()
	if inst.upgrade then
		inst.upgrade()
	end
end

local function dropOwned(list, owner)
	for i = #list, 1, -1 do
		if list[i]._owner == owner then
			table.remove(list, i)
		end
	end
end

--- Stop the instance as H7 does when it unloads a plugin: destroy h7.Root,
--- cut its connections and timers, stop its tasks, and take away its rows
--- and open surfaces. The world (sessions, windows, stores) stays.
function H7TestHarness:Restart()
	local inst = self._instance
	if not inst then
		error("Restart needs a started plugin", 2)
	end
	local sched = self._sched
	sched.drain()
	inst.h7.Root:Destroy()
	sched.drain()
	inst.live = false
	sched.drop(inst)
	for _, conn in inst.conns do
		conn:Disconnect()
	end
	for _, session in self._sessions do
		dropOwned(session._rows, inst)
	end
	for _, w in self._windows do
		dropOwned(w._fronts, inst)
	end
	sched.active = nil
	self._instance = nil
	self:Start()
end

function H7TestHarness._equal(a, b): boolean
	if a == b then
		return true
	end
	if type(a) ~= "table" or type(b) ~= "table" then
		return false
	end
	for k, v in a do
		if not H7TestHarness._equal(v, b[k]) then
			return false
		end
	end
	for k in b do
		if a[k] == nil then
			return false
		end
	end
	return true
end

-- The schedulers of every harness the spec made, at top level or in a case.
-- A harness may outlive the case that made it, so each case end checks all.
local made = {}

--- h.History's chats for History:Scan and :Read. It adds to h.History
--- (Usage and PluginUsage rows may come with it), so call it after h.History
--- is made.
local function historyChats(h)
	local mock = h.History or {}
	h.History = mock
	mock.Calls = mock.Calls or {}
	mock._chats = {}
	mock._entries = {}
	function mock.SetChats(self, chats)
		local list = {}
		for i, c in chats do
			if type(c) ~= "table" or type(c.ChatId) ~= "string" then
				error("H7Test: History:SetChats: chat " .. i .. " has no ChatId", 2)
			end
			table.insert(list, {
				ChatId = c.ChatId,
				Backend = c.Backend or "claude",
				Cwd = c.Cwd or "",
				Title = c.Title or "",
				UpdatedAtMs = c.UpdatedAtMs or 0,
			})
		end
		self._chats = list
	end
	function mock.SetEntries(self, chatId: string, entries)
		self._entries[chatId] = if entries == nil then nil else copy(entries)
	end
end

local function newHarness()
	local sched = newScheduler()
	table.insert(made, sched)
	local h = setmetatable({
		_sched = sched,
		_sessions = {},
		_windows = {},
		_chats = {},
		_agents = {},
		_git = {},
		_plugins = {},
		_registry = {},
		_details = {},
		_health = {},
		_costs = {},
		_log = {},
		_pluginSettings = {},
		_pluginKeys = {},
		_pluginKeyDefaults = {},
		_grants = {},
		_worktrees = {},
		_exported = nil,
		_about = {},
		_settings = {},
		-- Secret settings' values, by key (h:SetSecret).
		_secrets = {},
		_folderSettings = {},
		_stores = {},
		_watches = {},
		_toolCalls = 0,
		_provided = {},
		_bound = {},
		_instance = nil,
		Logs = {},
		Problems = {},
		Notes = {},
	}, H7TestHarness)
	h._pending = state(sched, {})
	h.Presence = {
		Activity = nil,
		Sent = {},
		Connects = {},
		-- Nothing set yet: "off", as services/presence.rs state_of says.
		_status = state(sched, { State = "off", Detail = "" }),
		SetStatus = function(self, status, detail)
			self._status:Set({ State = status, Detail = detail or "" })
			if h._instance then
				sched.settle()
			end
		end,
	}
	h.Clock = {
		Now = function(_self)
			return sched.now
		end,
		Advance = function(_self, ms)
			sched.advance(ms)
		end,
	}
	h.Clipboard = {
		Copied = {},
		-- What Clipboard:Read gives in an invoked Run (nil: nothing).
		Set = function(self, text)
			assert(text == nil or type(text) == "string", "Set needs a string or nil")
			self._text = text
		end,
		-- True: the window cannot copy or read (Copy gives false, Read nil).
		Refuse = function(self, on)
			self._refuse = on and true or nil
		end,
	}
	-- Workspace's trust and files (h.Workspace), and the Id-only stand-in
	-- each thread gets in Folder.Sessions without sessions read: one
	-- read-only table per thread, which Window:OpenSession takes.
	local standIns = setmetatable({}, { __mode = "k" })
	local standsFor = setmetatable({}, { __mode = "k" })
	h.Workspace = {
		_trust = {},
		_files = {},
		SetTrusted = function(_self, folder: string, on: boolean)
			h.Workspace._trust[folder] = on
		end,
		SetFile = function(_self, path: string, present: boolean?)
			h.Workspace._files[path] = if present == false then nil else true
		end,
		_standIn = function(s)
			local t = standIns[s]
			if t == nil then
				t = table.freeze({ Id = s.Id })
				standIns[s] = t
				standsFor[t] = s
			end
			return t
		end,
		-- The FakeSession a stand-in names, else session itself.
		_session = function(session)
			return standsFor[session] or session
		end,
	}
	h.Model = {
		Calls = {},
		_list = state(sched, {}),
		Reply = function(self, fn)
			assert(type(fn) == "function", "Reply needs a function")
			self._reply = fn
		end,
		SetModels = function(self, models)
			assert(type(models) == "table", "SetModels needs a list of ModelInfo")
			self._list._set(copy(models))
		end,
	}
	h.Exec = {
		Calls = {},
		_stubs = {},
		Stub = function(self, program, args, result)
			table.insert(self._stubs, { program = program, args = args, result = result })
		end,
	}
	h.Fs = {
		-- By keyOf: { path, text }.
		_files = {},
		SetFile = function(self, path, text)
			local p, err = fsPath(h, path)
			if not p then
				error("H7Test: Fs:SetFile: " .. err.message, 2)
			end
			self._files[keyOf(p)] = if text == nil then nil else { path = p, text = tostring(text) }
		end,
		File = function(self, path)
			local p, err = fsPath(h, path)
			if not p then
				error("H7Test: Fs:File: " .. err.message, 2)
			end
			local f = self._files[keyOf(p)]
			return f and f.text
		end,
	}
	h.Net = {
		Calls = {},
		-- By "<METHOD> <url>", "*" for any method.
		_stubs = {},
		Stub = function(self, url, response, method)
			self._stubs[(method or "*") .. " " .. url] = response
		end,
	}
	h.History = {
		Calls = {},
		_usage = {},
		_plugins = {},
		SetUsage = function(self, rows)
			self._usage = copy(rows)
		end,
		SetPluginUsage = function(self, rows)
			self._plugins = copy(rows)
		end,
	}
	h.Theme = {
		Palettes = {},
		Current = nil,
		Motion = nil,
		SetClientReduced = function(self, reduced)
			self._clientReduced = reduced
			refresh(h)
			if h._instance then
				sched.settle()
			end
		end,
	}
	h.Backends = {
		_all = { claudeBackend() },
		_usage = {},
		SetUsage = function(self, id, usage)
			self._usage[id] = usage
		end,
		Set = function(self, info)
			assert(type(info) == "table" and type(info.Id) == "string", "Set needs a BackendInfo with an Id")
			for i, had in self._all do
				if had.Id == info.Id then
					self._all[i] = copy(info)
					refresh(h)
					return
				end
			end
			table.insert(self._all, copy(info))
			refresh(h)
		end,
	}
	h.Git = {
		SetStatus = function(_self, folder, status)
			h._git[folder] = status
			refresh(h)
			if h._instance then
				sched.settle()
			end
		end,
		-- What Git:Worktrees gives for repo and every folder in its trees.
		SetWorktrees = function(_self, repo, trees)
			h._worktrees[keyOf(repo)] = { trees = copy(trees) }
		end,
		-- The next call of method fails with err.
		Fail = function(self, method, err)
			self._fails[method] = err
		end,
		Calls = {},
		_fails = {},
	}
	h.Chat = { Forks = {} }
	h.Agents = {
		Started = {},
		Threads = {},
		-- Every Start fails with err (nil: they start again).
		Fail = function(self, err)
			self._fail = err
		end,
	}
	h.Plugins = {
		Calls = {},
		_jobs = {},
		_fails = {},
		-- The next call of method ("Rebind" or "Revoke") fails with err.
		Fail = function(self, method, err)
			self._fails[method] = err
		end,
		-- The members throw h7/unavailable, as an H7 that does not wire them.
		Unavailable = function(self, members)
			self._unavailable = {}
			for _, member in members do
				self._unavailable[member] = true
			end
		end,
		_unavailable = {},
		Set = function(_self, list)
			h._plugins = copy(list)
			refresh(h)
			if h._instance then
				sched.settle()
			end
		end,
		SetRegistry = function(_self, entries)
			h._registry = copy(entries)
		end,
		SetDetail = function(_self, name, detail)
			h._details[name] = copy(detail)
		end,
		SetHealth = function(_self, name, checks)
			h._health[name] = copy(checks)
		end,
		SetCosts = function(_self, costs)
			h._costs = copy(costs)
			refresh(h)
			if h._instance then
				sched.settle()
			end
		end,
		SetLog = function(_self, lines)
			h._log = copy(lines)
			refresh(h)
			if h._instance then
				sched.settle()
			end
		end,
		SetSettings = function(_self, name, form)
			h._pluginSettings[name] = copy(form)
			refresh(h)
			if h._instance then
				sched.settle()
			end
		end,
		SetKeys = function(_self, name, bindings)
			h._pluginKeys[name] = copy(bindings)
			local defaults = {}
			for _, b in bindings do
				defaults[b.Action] = copy(b.Keys)
			end
			h._pluginKeyDefaults[name] = defaults
			refresh(h)
			if h._instance then
				sched.settle()
			end
		end,
		SetGrants = function(_self, name, grants)
			h._grants[name] = copy(grants)
			refresh(h)
			if h._instance then
				sched.settle()
			end
		end,
		_held = false,
		_waiting = {},
		HoldRegistry = function(self, on)
			self._held = on == true
			if not self._held then
				local waiting = self._waiting
				self._waiting = {}
				for _, answer in waiting do
					answer()
				end
				sched.settle()
			end
		end,
		_healthHeld = false,
		_healthWaiting = {},
		HoldHealth = function(self, on)
			self._healthHeld = on == true
			if not self._healthHeld then
				local waiting = self._healthWaiting
				self._healthWaiting = {}
				for i = #waiting, 1, -1 do
					waiting[i]()
				end
				sched.settle()
			end
		end,
		Step = function(self, name, step, err)
			local found
			for i = #self._jobs, 1, -1 do
				if self._jobs[i].Name == name then
					found = self._jobs[i]
					break
				end
			end
			if not found then
				error("no Job for " .. tostring(name), 2)
			end
			if err ~= nil then
				found.Error:Set(err)
			end
			found.Step:Set(step)
			if step == "done" then
				if found._verb == "Remove" then
					for i, p in h._plugins do
						if p.Name == name then
							table.remove(h._plugins, i)
							break
						end
					end
					refresh(h)
				end
				found.Done:_settle(true)
			elseif step == "failed" or step == "declined" then
				found.Done:_settle(false)
			end
			sched.settle()
		end,
	}
	historyChats(h)
	return h
end

local fake = {}

fake.H7Test = {
	new = newHarness,
}

--- The `h7` a spec file itself sees: modules it requires may call
--- GetService at load. It is a harness nobody starts.
function fake.detached()
	local h = newHarness()
	local inst = newInstance(h)
	return inst.h7
end

fake.requirer = requirer

--- End a case (or the spec's load): check every harness the spec made, then
--- raise the first failed Spawn nothing handled. Each failure is reported once.
function fake.finish()
	local first
	for _, sched in made do
		local ok, err = pcall(sched.finish)
		if not ok and first == nil then
			first = err
		end
	end
	if first ~= nil then
		error(first, 0)
	end
end

--- After a case that failed or ran out of time: drop what its tasks left
--- (unraised failures, errors, ready tasks) so the next case starts clean.
function fake.reset()
	for _, sched in made do
		sched.failures = {}
		sched.errors = {}
		sched.ready = {}
	end
end

return fake
