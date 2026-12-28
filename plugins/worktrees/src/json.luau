--!strict
-- A small JSON reader for the log entries threads.transcript returns
-- (TranscriptEntry.Json). null reads as nil, so a null field is absent.

local M = {}

local ESCAPES: { [string]: string } = {
	["\""] = "\"",
	["\\"] = "\\",
	["/"] = "/",
	b = "\b",
	f = "\f",
	n = "\n",
	r = "\r",
	t = "\t",
}

--- The value `text` holds, or nil and why not.
function M.decode(text: string): (any, string?)
	local pos = 1

	local function fail(what: string): never
		error({ json = what .. " at " .. pos }, 0)
	end

	local function skip()
		pos = string.find(text, "[^ \t\r\n]", pos) or (#text + 1)
	end

	local value: () -> any

	local function str(): string
		-- pos is on the opening quote.
		pos += 1
		local parts = {}
		while true do
			local stop = string.find(text, "[\"\\]", pos)
			if stop == nil then
				fail("unterminated string")
			end
			table.insert(parts, string.sub(text, pos, stop - 1))
			local c = string.sub(text, stop, stop)
			if c == "\"" then
				pos = stop + 1
				return table.concat(parts)
			end
			local e = string.sub(text, stop + 1, stop + 1)
			if e == "u" then
				local hex = string.sub(text, stop + 2, stop + 5)
				local code = tonumber(hex, 16)
				if code == nil or #hex ~= 4 then
					fail("bad \\u escape")
				end
				pos = stop + 6
				-- A surrogate pair is one character.
				if code >= 0xD800 and code <= 0xDBFF and string.sub(text, pos, pos + 1) == "\\u" then
					local low = tonumber(string.sub(text, pos + 2, pos + 5), 16)
					if low and low >= 0xDC00 and low <= 0xDFFF then
						code = 0x10000 + (code - 0xD800) * 0x400 + (low - 0xDC00)
						pos += 6
					end
				end
				table.insert(parts, utf8.char(code))
			else
				local plain = ESCAPES[e]
				if plain == nil then
					fail("bad escape")
				end
				table.insert(parts, plain)
				pos = stop + 2
			end
		end
	end

	function value(): any
		skip()
		local c = string.sub(text, pos, pos)
		if c == "{" then
			pos += 1
			local out = {}
			skip()
			if string.sub(text, pos, pos) == "}" then
				pos += 1
				return out
			end
			while true do
				skip()
				if string.sub(text, pos, pos) ~= "\"" then
					fail("expected a key")
				end
				local key = str()
				skip()
				if string.sub(text, pos, pos) ~= ":" then
					fail("expected ':'")
				end
				pos += 1
				out[key] = value()
				skip()
				local sep = string.sub(text, pos, pos)
				pos += 1
				if sep == "}" then
					return out
				elseif sep ~= "," then
					fail("expected ',' or '}'")
				end
			end
		elseif c == "[" then
			pos += 1
			local out = {}
			skip()
			if string.sub(text, pos, pos) == "]" then
				pos += 1
				return out
			end
			local n = 0
			while true do
				n += 1
				out[n] = value()
				skip()
				local sep = string.sub(text, pos, pos)
				pos += 1
				if sep == "]" then
					return out
				elseif sep ~= "," then
					fail("expected ',' or ']'")
				end
			end
		elseif c == "\"" then
			return str()
		elseif string.sub(text, pos, pos + 3) == "true" then
			pos += 4
			return true
		elseif string.sub(text, pos, pos + 4) == "false" then
			pos += 5
			return false
		elseif string.sub(text, pos, pos + 3) == "null" then
			pos += 4
			return nil
		end
		local num = string.match(text, "^-?%d+%.?%d*[eE]?[-+]?%d*", pos)
		local n = if num then tonumber(num) else nil
		if num == nil or n == nil then
			fail("unexpected character")
		end
		pos += #(num :: string)
		return n
	end

	local ok, result = pcall(function()
		local v = value()
		skip()
		if pos <= #text then
			fail("text after the value")
		end
		return v
	end)
	if ok then
		return result, nil
	end
	if type(result) == "table" and result.json then
		return nil, result.json
	end
	return nil, tostring(result)
end

return M
