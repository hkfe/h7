--!nocheck
-- `H7Test` as specs see it. Each method calls the native one, which
-- answers `(true, ...)` or `(false, err)`; a failure is raised here, at
-- the spec's own line, as `{ code, message, next }`. What failed the
-- spec during the step (a refusal it did not expect, a call no stub
-- answers) is raised here too, as text.

local new, errorMt = ...

local METHODS = {
	"Stub",
	"Start",
	"Command",
	"Key",
	"Invoke",
	"Hook",
	"Health",
	"CallTool",
	"Search",
	"Fetch",
	"Emit",
	"Advance",
	"Now",
	"Calls",
	"Refused",
	"Node",
	"Panel",
	"Mount",
	"Accent",
	"Log",
	"Status",
	"Notices",
	"Reload",
	"SetSetting",
	"Options",
	"Press",
	"Change",
	"Submit",
	"Intents",
	"Replies",
	"Answer",
	"Page",
	"Complete",
	"Close",
	"EndSession",
	"Workspace",
	"Consent",
	"LastRefusal",
	"Effects",
}

-- A JSON string, as a window writes one.
local function jsonString(s: string): string
	local escaped = string.gsub(s, '[%c"\\]', function(c)
		if c == '"' or c == "\\" then
			return "\\" .. c
		end
		return string.format("\\u%04x", string.byte(c))
	end)
	return '"' .. escaped .. '"'
end

-- Steps whose arguments change on the way in. A multi's answer is a list
-- of ids: it goes as the JSON list a window sends.
local ARGS = {
	Answer = function(prompt, value, ...)
		if type(value) ~= "table" then
			return prompt, value, ...
		end
		local parts = {}
		for i, id in value do
			if type(i) ~= "number" or type(id) ~= "string" then
				error("Answer takes a string, or a list of ids for a multi", 3)
			end
			table.insert(parts, jsonString(id))
		end
		return prompt, "[" .. table.concat(parts, ",") .. "]", ...
	end,
}

local Test = {}
Test.__index = Test

for _, name in METHODS do
	local shape = ARGS[name]
	Test[name] = function(self, ...)
		if getmetatable(self) ~= Test then
			error("call H7Test methods with a colon: h:" .. name .. "(...)", 2)
		end
		local native = self._native
		local r
		if shape then
			r = table.pack(native[name](native, shape(...)))
		else
			r = table.pack(native[name](native, ...))
		end
		local _, fault = native:TakeFaults()
		if fault then
			error(fault, 2)
		end
		if r[1] then
			return table.unpack(r, 2, r.n)
		end
		error(setmetatable(r[2], errorMt), 2)
	end
end

--- Runs `fn`, whose steps may see the plugin's calls refused with `code`:
--- those do not fail the spec, and at least one must come. Gives the
--- first, `{ Code, Tool, Action, To, From }`. Another loaded plugin's
--- refusal still fails the spec.
function Test.ExpectRefusal(self, code: string, fn: () -> ())
	if getmetatable(self) ~= Test then
		error("call H7Test methods with a colon: h:ExpectRefusal(...)", 2)
	end
	if type(code) ~= "string" then
		error("ExpectRefusal needs a code, such as h7/consent_needed", 2)
	end
	if type(fn) ~= "function" then
		error("ExpectRefusal needs a function that runs the steps", 2)
	end
	local native = self._native
	local began = table.pack(native:ExpectBegin(code))
	if not began[1] then
		error(setmetatable(began[2], errorMt), 2)
	end
	local ok, err = pcall(fn)
	local ended = table.pack(native:ExpectEnd())
	if not ok then
		error(err, 0)
	end
	local first = ended[2]
	if first == nil then
		error("expected the plugin's calls to be refused " .. code .. ", and none was", 2)
	end
	return first
end

local H7Test = {}

--- A fake H7 running this plugin. `opts.Now`: Unix ms the clock starts at.
--- `opts.Plugins`: other plugins to load beside it, each with its own
--- grant, so calls between them go the real way (`Plugins:Get`).
--- `opts.Dry`: run the plugin dry. A call that is not a read is not sent:
--- it gets an empty success, and `h:Effects()` lists it.
function H7Test.new(opts: { Now: number?, Plugins: { string }?, Dry: boolean? }?)
	return setmetatable({ _native = new(opts) }, Test)
end

--- What a stub returns to fail the call it answers.
function H7Test.Error(code: string, message: string?, next: string?)
	assert(type(code) == "string", "H7Test.Error needs a code, such as h7/unavailable")
	return setmetatable({ code = code, message = message or code, next = next or "" }, errorMt)
end

errorMt.__tostring = function(e)
	return tostring(e.code) .. ": " .. tostring(e.message)
end

return table.freeze(H7Test)
