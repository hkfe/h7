--!nocheck
-- `H7Test` as specs see it. Each method calls the native one, which
-- answers `(true, ...)` or `(false, err)`; a failure is raised here, at
-- the spec's own line, as `{ code, message, next }`.

local new, errorMt = ...

local METHODS = {
	"Stub",
	"Start",
	"Command",
	"Key",
	"Invoke",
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
	"Close",
	"EndSession",
}

local Test = {}
Test.__index = Test

for _, name in METHODS do
	Test[name] = function(self, ...)
		if getmetatable(self) ~= Test then
			error("call H7Test methods with a colon: h:" .. name .. "(...)", 2)
		end
		local native = self._native
		local r = table.pack(native[name](native, ...))
		if r[1] then
			return table.unpack(r, 2, r.n)
		end
		error(setmetatable(r[2], errorMt), 2)
	end
end

local H7Test = {}

--- A fake H7 running this plugin. `opts.Now`: Unix ms the clock starts at.
function H7Test.new(opts: { Now: number? }?)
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
