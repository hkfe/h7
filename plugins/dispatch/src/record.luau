--!strict
-- A dispatch's record (pure) and the text the plugin's store keeps of it:
-- a line per field, `name<TAB>value`, with tab, line break, carriage
-- return and backslash written as \t, \n, \r, \\.

local M = {}

--- A dispatch that was filed: its issue and what became of it. state is
--- running, done or failed. session is the agent's thread, origin the
--- thread it was filed from.
export type Record = {
	number: number,
	title: string,
	repo: string,
	url: string?,
	state: string,
	pr: string?,
	error: string?,
	session: string?,
	origin: string?,
	-- The clone it was filed from: gh runs there for it later.
	folder: string?,
	at: number,
}

local ESCAPE = { ["\t"] = "\\t", ["\n"] = "\\n", ["\r"] = "\\r", ["\\"] = "\\\\" }
local UNESCAPE = { t = "\t", n = "\n", r = "\r", ["\\"] = "\\" }

local function escape(text: string): string
	return (string.gsub(text, "[\t\n\r\\]", ESCAPE))
end

local function unescape(text: string): string
	return (string.gsub(text, "\\(.)", function(c: string): string
		return UNESCAPE[c] or ("\\" .. c)
	end))
end

local TEXT = { "title", "repo", "url", "state", "pr", "error", "session", "origin", "folder" }

function M.encode(r: Record): string
	local lines = { "number\t" .. r.number, "at\t" .. r.at }
	local fields: { [string]: any } = r :: any
	for _, name in TEXT do
		local value = fields[name]
		if type(value) == "string" then
			table.insert(lines, name .. "\t" .. escape(value))
		end
	end
	return table.concat(lines, "\n")
end

--- M.encode's text as a record; nil when it is not one.
function M.decode(text: string): Record?
	local fields: { [string]: string } = {}
	for line in string.gmatch(text, "[^\n]+") do
		local name, value = string.match(line, "^(%w+)\t(.*)$")
		if name and value then
			fields[name] = unescape(value)
		end
	end
	local number, at = tonumber(fields.number), tonumber(fields.at)
	if not number or not at or not fields.title or not fields.repo or not fields.state then
		return nil
	end
	return {
		number = number,
		title = fields.title,
		repo = fields.repo,
		url = fields.url,
		state = fields.state,
		pr = fields.pr,
		error = fields.error,
		session = fields.session,
		origin = fields.origin,
		folder = fields.folder,
		at = at,
	}
end

return M
