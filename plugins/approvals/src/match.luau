--!strict
-- The pattern matcher (pure), unchanged from 0.4 except that a call's texts
-- come from its ToolCall.Subjects, which H7 fills for every backend:
--
-- - `Tool` matches every call of that tool; `Tool(glob)` matches when the
--   glob matches one of the call's subjects.
-- - A command's subjects are the whole command, then each part split at
--   `;`, `&`, `|` and line breaks; a file tool's, its path with `\` read
--   as `/` (and lowercased on Windows); a web fetch's, the URL's host,
--   lowercased.
-- - `*` is any run of characters (in a path, within one folder), `**` any
--   run across folders, `?` one character.

local M = {}

-- The kinds whose subjects are paths, and the one whose subject is a host.
local PATHS = { look = true, edit = true, create = true }
local WEB = "web"

-- Where "don't ask again" may keep a rule.
local SCOPES = { session = true, folder = true, global = true }

-- The byte after the UTF-8 character that starts at byte `t`.
local function after(text: string, t: number): number
	local b = string.byte(text, t)
	if b == nil or b < 0xC0 then
		return t + 1
	end
	local n = if b >= 0xF0 then 4 elseif b >= 0xE0 then 3 else 2
	return math.min(t + n, #text + 1)
end

--- Whether all of `text` matches glob `pat`. In a path, `*` and `?` stop
--- at `/`, and a `**/` folder also matches no folder at all. Each
--- (pattern, text) position is tried once, so many stars stay quick.
function M.glob(pat: string, text: string, path: boolean): boolean
	local seen: { [number]: boolean } = {}
	local width = #text + 2
	local from: (number, number) -> boolean

	local function step(p: number, t: number): boolean
		if p > #pat then
			return t > #text
		end
		local c = string.sub(pat, p, p)
		if c == "*" then
			if string.sub(pat, p + 1, p + 1) == "*" then
				local rest = p + 2
				local whole = path
					and (p == 1 or string.sub(pat, p - 1, p - 1) == "/")
					and string.sub(pat, rest, rest) == "/"
				if whole and from(rest + 1, t) then
					return true
				end
				for k = t, #text + 1 do
					if from(rest, k) then
						return true
					end
				end
				return false
			end
			for k = t, #text + 1 do
				if from(p + 1, k) then
					return true
				end
				if path and string.sub(text, k, k) == "/" then
					return false
				end
			end
			return false
		elseif c == "?" then
			if t > #text or (path and string.sub(text, t, t) == "/") then
				return false
			end
			return from(p + 1, after(text, t))
		elseif string.sub(text, t, t) ~= c then
			return false
		end
		return from(p + 1, t + 1)
	end

	from = function(p: number, t: number): boolean
		local key = p * width + t
		local known = seen[key]
		if known == nil then
			known = step(p, t)
			seen[key] = known
		end
		return known
	end

	return from(1, 1)
end

--- `Tool(glob)` as its tool and glob; a bare `Tool` has no glob.
function M.parse(spec: string): (string?, string?)
	local tool, inner = string.match(spec, "^%s*([%w_%-%*]+)%((.*)%)%s*$")
	if tool then
		return tool, inner
	end
	return string.match(spec, "^%s*([%w_%-%*]+)%s*$"), nil
end

--- The first pattern of `list` that `call` matches, if any. `windows`:
--- path patterns are read as H7 reads paths there (`\` as `/`, any case).
function M.first(list: { string }, call: ToolCall, windows: boolean): string?
	local path = PATHS[call.Kind] == true
	local web = call.Kind == WEB
	local subjects = call.Subjects or {}
	for _, spec in list do
		local want, pat = M.parse(spec)
		if want and M.glob(want, call.Name, false) then
			if pat == nil then
				return spec
			end
			if path then
				pat = string.gsub(pat, "\\", "/")
				if windows then
					pat = string.lower(pat)
				end
			elseif web then
				pat = string.lower(pat)
			end
			for _, text in subjects do
				if M.glob(pat, text, path) then
					return spec
				end
			end
		end
	end
	return nil
end

--- The scopes of `wanted` that H7 offers for this request, in its order:
--- `offer_scopes` narrows the offer, it never adds to it.
function M.offer(wanted: { string }, offered: { string }): { string }
	local keep: { [string]: boolean } = {}
	for _, name in wanted do
		if SCOPES[name] then
			keep[name] = true
		end
	end
	local out: { string } = {}
	for _, name in offered do
		if keep[name] then
			table.insert(out, name)
		end
	end
	return out
end

return M
