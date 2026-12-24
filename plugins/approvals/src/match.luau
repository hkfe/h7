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
-- - A Codex file change (`Patch`, as in 0.4.1) is checked against Patch,
--   Edit, MultiEdit and Write patterns, with each file it changes (and any
--   file it moves one to) as a path, both as given and as a full path from
--   the thread's folder with `.` and `..` worked out: it matches when any
--   one of them does. H7 gives a change no subjects, so they are read from
--   its input here. A change whose files are not known is asked about when
--   a Patch, Edit, MultiEdit or Write pattern with a glob is set.

local M = {}

-- The kinds whose subjects are paths, and the one whose subject is a host.
local PATHS = { look = true, edit = true, create = true }
local WEB = "web"

-- The tools whose patterns a Codex `Patch` (a change to several files)
-- is checked against.
local PATCH_AS = { "Patch", "Edit", "MultiEdit", "Write" }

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

-- A file path as globs see it: `/` for `\`, any case on Windows.
local function asPath(file: string, windows: boolean): string
	file = string.gsub(file, "\\", "/")
	return if windows then string.lower(file) else file
end

--- `file` (as a glob sees it) as a full path from `cwd`, with `.`, `..`
--- and doubled `/` worked out. Nil when it is already that, or when it is
--- relative and there is no folder to read it from.
function M.resolved(file: string, cwd: string?, windows: boolean): string?
	local root, rest = string.match(file, "^(/+)(.*)$")
	if root == nil then
		root, rest = string.match(file, "^(%a:/+)(.*)$")
	end
	if root == nil then
		if cwd == nil or cwd == "" then
			return nil
		end
		local base = asPath(cwd, windows)
		root, rest = string.match(base, "^(/+)(.*)$")
		if root == nil then
			root, rest = string.match(base, "^(%a:/+)(.*)$")
		end
		if root == nil then
			return nil
		end
		rest = (rest :: string) .. "/" .. file
	end
	local parts: { string } = {}
	for part in string.gmatch(rest :: string, "[^/]+") do
		if part == ".." then
			if #parts > 0 then
				table.remove(parts)
			end
		elseif part ~= "." then
			table.insert(parts, part)
		end
	end
	local full = string.gsub(root :: string, "/+$", "/") .. table.concat(parts, "/")
	return if full ~= file then full else nil
end

--- The paths a Codex change (`Patch`) touches, as globs see them: each
--- file it changes or moves one to, also as a full path from `cwd`.
function M.patchPaths(input: any, cwd: string?, windows: boolean): { string }
	local all: { string } = {}
	if type(input) ~= "table" or type(input.changes) ~= "table" then
		return all
	end
	for _, change in input.changes do
		if type(change) ~= "table" then
			continue
		end
		local kind = if type(change.kind) == "table" then change.kind else {}
		for _, file in { change.path or false, kind.move_path or false, kind.movePath or false } :: { any } do
			if type(file) == "string" then
				local path = asPath(file, windows)
				table.insert(all, path)
				local full = M.resolved(path, cwd, windows)
				if full then
					table.insert(all, full)
				end
			end
		end
	end
	return all
end

-- Whether a pattern's tool part covers the call's tool.
local function names(want: string, tool: string): boolean
	if tool == "Patch" then
		for _, name in PATCH_AS do
			if M.glob(want, name, false) then
				return true
			end
		end
		return false
	end
	return M.glob(want, tool, false)
end

--- The first pattern of `list` that `call` matches, if any. Else, for a
--- Codex change whose files are not known, the first glob pattern that
--- could have matched one of them, as the second value. `windows`: path
--- patterns are read as H7 reads paths there (`\` as `/`, any case).
--- `cwd`: the thread's folder, for a Codex change's relative paths.
function M.first(list: { string }, call: ToolCall, windows: boolean, cwd: string?): (string?, string?)
	local patch = call.Name == "Patch"
	local path = patch or PATHS[call.Kind] == true
	local web = call.Kind == WEB
	local subjects = if patch then M.patchPaths(call.Input, cwd, windows) else call.Subjects or {}
	local unsure: string? = nil
	for _, spec in list do
		local want, pat = M.parse(spec)
		if want and names(want, call.Name) then
			if pat == nil then
				return spec, nil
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
					return spec, nil
				end
			end
			if patch and #subjects == 0 and unsure == nil then
				unsure = spec
			end
		end
	end
	return nil, unsure
end

--- A scope an approval can be remembered for (ApprovalRequest.Offer).
export type Scope = "session" | "folder" | "global"

--- The scopes of `wanted` that H7 offers for this request, in its order:
--- `offer_scopes` narrows the offer, it never adds to it.
function M.offer(wanted: { string }, offered: { Scope }): { Scope }
	local keep: { [string]: boolean } = {}
	for _, name in wanted do
		if SCOPES[name] then
			keep[name] = true
		end
	end
	local out: { Scope } = {}
	for _, name in offered do
		if keep[name] then
			table.insert(out, name)
		end
	end
	return out
end

return M
