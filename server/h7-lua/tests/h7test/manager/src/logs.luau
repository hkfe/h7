--!strict
-- The Logs tab's text (pure, spec 15.7): the filter and the level keys.

local M = {}

--- What each level is called on the tab: "only errors".
M.NAMES = { error = "errors", warn = "warnings", info = "info" } :: { [string]: string }

--- The key that picks level.
function M.key(level: string): string
	return string.sub(level, 1, 1)
end

--- The lines whose plugin or text holds the words, in any case. The words
--- are plain text, not a pattern.
function M.filter(lines: { LogEntry }, words: string): { LogEntry }
	local needle = string.lower((string.gsub(words, "^%s*(.-)%s*$", "%1")))
	if needle == "" then
		return lines
	end
	local out = {}
	for _, line in lines do
		local hay = string.lower(line.Plugin .. "\n" .. line.Text)
		if string.find(hay, needle, 1, true) then
			table.insert(out, line)
		end
	end
	return out
end

return M
