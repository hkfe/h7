--!nocheck
-- The spec side of the harness: describe/it/beforeEach collect cases,
-- expect checks values, and Rust runs one case at a time through `run` so
-- it can hold each case to its time limit.

local native, fake, globals, specName = ...

local root = { name = nil, befores = {} }
local stack = { root }
local cases = {}
local collecting = true

local function describe(name: string, body: () -> ())
	assert(type(name) == "string", "describe needs a name")
	assert(type(body) == "function", "describe needs a function")
	assert(collecting, "describe runs only at the top of a spec")
	table.insert(stack, { name = name, befores = {} })
	body()
	table.remove(stack)
end

local function it(name: string, body: () -> ())
	assert(type(name) == "string", "it needs a name")
	assert(type(body) == "function", "it needs a function")
	assert(collecting, "it runs only at the top of a spec or in describe")
	local chain = table.clone(stack)
	local names = {}
	for _, group in chain do
		if group.name then
			table.insert(names, group.name)
		end
	end
	table.insert(names, name)
	table.insert(cases, { name = table.concat(names, " > "), body = body, chain = chain })
end

local function beforeEach(body: () -> ())
	assert(type(body) == "function", "beforeEach needs a function")
	assert(collecting, "beforeEach runs only at the top of a spec or in describe")
	table.insert(stack[#stack].befores, body)
end

-- Values as the messages show them: strings quoted, tables with sorted keys.
local function show(x, seen): string
	seen = seen or {}
	if type(x) == "string" then
		-- %q continues a line with a backslash; show "\n" instead.
		return (string.gsub(string.format("%q", x), "\\\n", "\\n"))
	elseif type(x) ~= "table" then
		return tostring(x)
	elseif seen[x] then
		return "{...}"
	end
	seen[x] = true
	local keys = {}
	for k in x do
		table.insert(keys, k)
	end
	table.sort(keys, function(a, b)
		if type(a) == type(b) and (type(a) == "number" or type(a) == "string") then
			return a < b
		end
		return type(a) < type(b)
	end)
	local parts = {}
	for i, k in keys do
		if k == i then
			table.insert(parts, show(x[k], seen))
		else
			table.insert(parts, tostring(k) .. " = " .. show(x[k], seen))
		end
	end
	return "{" .. table.concat(parts, ", ") .. "}"
end

local function equal(a, b, seen): boolean
	if a == b then
		return true
	end
	if type(a) ~= "table" or type(b) ~= "table" then
		return false
	end
	seen = seen or {}
	if seen[a] == b then
		return true
	end
	seen[a] = b
	for k, v in a do
		if not equal(v, b[k], seen) then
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

local function contains(got, part): boolean
	if type(got) == "string" and type(part) == "string" then
		return string.find(got, part, 1, true) ~= nil
	end
	if type(got) == "table" then
		for _, v in got do
			if equal(v, part) then
				return true
			end
		end
	end
	return false
end

local Expectation = {}
Expectation.__index = Expectation

-- Level 3: the spec line that called the matcher.
local function check(self, pass: boolean, wanted: string)
	if pass == self._negated then
		local want = if self._negated then "not " .. wanted else wanted
		error("expected " .. want .. ", got " .. show(self._value), 3)
	end
end

function Expectation:toBe(expected)
	check(self, rawequal(self._value, expected) or self._value == expected, show(expected))
end

function Expectation:toEqual(expected)
	check(self, equal(self._value, expected), show(expected))
end

function Expectation:toMatch(pattern: string)
	local got = self._value
	check(self, type(got) == "string" and string.find(got, pattern) ~= nil, "a match for " .. show(pattern))
end

function Expectation:toContain(part)
	check(self, contains(self._value, part), "something containing " .. show(part))
end

function Expectation:toBeNil()
	check(self, self._value == nil, "nil")
end

function Expectation:toBeTruthy()
	check(self, not not self._value, "a truthy value")
end

function Expectation:toThrow(code: string?)
	local fn = self._value
	if type(fn) ~= "function" then
		error("toThrow needs a function, got " .. show(fn), 2)
	end
	local ok, err = pcall(fn)
	local text = if type(err) == "table" then tostring(err.code or "") .. ": " .. tostring(err.message or "") else tostring(err)
	local pass = not ok and (code == nil or string.find(text, code, 1, true) ~= nil)
	if self._negated == pass then
		local wanted = if code then "an error with " .. show(code) else "an error"
		local got = if ok then "no error" else show(text)
		error("expected " .. (if self._negated then "not " else "") .. wanted .. ", got " .. got, 2)
	end
end

function Expectation:toMatchSnapshot(name: string)
	if self._negated then
		error("toMatchSnapshot cannot be negated", 2)
	end
	if type(name) ~= "string" then
		error("toMatchSnapshot needs a name", 2)
	end
	local text = if type(self._value) == "string" then self._value else show(self._value)
	local ok, err = pcall(native.snapshot, name, text)
	if not ok then
		error(tostring(err), 2)
	end
end

local function expect(value)
	local e = setmetatable({ _value = value, _negated = false }, Expectation)
	e.never = setmetatable({ _value = value, _negated = true }, Expectation)
	return e
end

local env = {
	describe = describe,
	it = it,
	beforeEach = beforeEach,
	expect = expect,
	H7Test = fake.H7Test,
	h7 = fake.detached(),
}
env.require = fake.requirer(env, "tests/" .. specName)
setmetatable(env, { __index = globals })

local runner = {}

function runner.load()
	local chunk = native.load("tests/" .. specName, "./" .. string.gsub(specName, "%.luau$", ""), env)
	chunk()
	collecting = false
	-- A failed Spawn during load fails the load, not the first case.
	fake.finish()
	if #cases == 0 then
		error("the spec has no test cases", 0)
	end
end

function runner.cases(filter: string?): { string }
	if filter then
		local kept = {}
		for _, case in cases do
			if string.find(specName .. " > " .. case.name, filter, 1, true) then
				table.insert(kept, case)
			end
		end
		cases = kept
	end
	local names = {}
	for _, case in cases do
		table.insert(names, case.name)
	end
	return names
end

local function message(err): string
	if type(err) == "table" then
		return tostring(err.code or "error") .. ": " .. tostring(err.message or show(err))
	end
	return tostring(err)
end

--- Run case i: nil when it passed, else why it failed.
function runner.run(i: number): string?
	local case = cases[i]
	local ok, err = pcall(function()
		for _, group in case.chain do
			for _, before in group.befores do
				before()
			end
		end
		case.body()
		fake.finish()
	end)
	if not ok then
		pcall(fake.finish)
	end
	if ok then
		return nil
	end
	return message(err)
end

--- Called with no time limit after a failed case: a case cut off by the
--- limit cannot finish its own cleanup.
function runner.reset()
	fake.reset()
end

return runner
