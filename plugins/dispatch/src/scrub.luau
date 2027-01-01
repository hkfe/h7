--!strict
-- The scrubber (pure): what goes public loses the user names of home
-- paths, emails, tokens and long ids. On 0.5 H7 did this (Secrets:Redact);
-- on 0.6 that call is for I0 callers only, so the plugin has its own.

local M = {}

-- Folder names in a home path that are not a person's.
local NOT_NAMES = {
	public = true,
	shared = true,
	default = true,
	["all users"] = true,
	root = true,
	user = true,
	runner = true,
}

-- Where a home path's user name is.
local HOMES = {
	"[Uu][Ss][Ee][Rr][Ss][/\\]+([^/\\%s\"'`<>]+)",
	"/home/([^/%s\"'`<>]+)",
}

--- The user names the home paths in `text` show.
function M.names(text: string): { string }
	local out: { string } = {}
	local seen: { [string]: boolean } = {}
	for _, pattern in HOMES do
		for name in string.gmatch(text, pattern) do
			local key = string.lower(name)
			if #name >= 2 and not NOT_NAMES[key] and not seen[key] then
				seen[key] = true
				table.insert(out, name)
			end
		end
	end
	return out
end

-- Every case of `name` in `text`, ignoring case, as `with`.
local function replace(text: string, name: string, with: string): string
	local lower, needle = string.lower(text), string.lower(name)
	local out = {}
	local at = 1
	while true do
		local i = string.find(lower, needle, at, true)
		if not i then
			break
		end
		table.insert(out, string.sub(text, at, i - 1))
		table.insert(out, with)
		at = i + #needle
	end
	table.insert(out, string.sub(text, at))
	return table.concat(out)
end

-- Token prefixes: the rest of the word goes with them.
local TOKENS = {
	"gh[pousr]_[%w_]+",
	"github_pat_[%w_]+",
	"sk%-[%w%-_]+",
	"xox[abprs]%-[%w%-]+",
	"AKIA[%u%d]+",
	"glpat%-[%w%-_]+",
	"[Bb]earer%s+[%w%-%._~%+/]+=*",
}

--- `text` without the user names in it and in `names`, emails, tokens and
--- long ids.
function M.redact(text: string, names: { string }?): string
	local all = M.names(text)
	for _, name in names or {} do
		table.insert(all, name)
	end
	-- Longest first, so a name inside another goes with it.
	table.sort(all, function(a: string, b: string): boolean
		return #a > #b
	end)
	for _, name in all do
		if #name >= 2 then
			text = replace(text, name, "<user>")
		end
	end
	text = string.gsub(text, "[%w%.%%%+%-_]+@[%w%-]+%.[%w%.%-]+", "<email>")
	for _, pattern in TOKENS do
		text = string.gsub(text, pattern, function(found: string): string
			if #found < 12 then
				return found
			end
			return "<token>"
		end)
	end
	-- A run of 32 or more hex digits, or a long base64 word: an id or a key.
	text = string.gsub(text, "%x+", function(found: string): string
		return if #found >= 32 then "<id>" else found
	end)
	text = string.gsub(text, "[%w%+_%-]+=*", function(found: string): string
		if #found >= 40 and string.find(found, "%d") and string.find(found, "%u") and string.find(found, "%l") then
			return "<secret>"
		end
		return found
	end)
	return text
end

return M
