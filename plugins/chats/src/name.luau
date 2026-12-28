--!strict
-- The name /rename gives: one line, trimmed.

local M = {}

function M.clean(text: string): string
	local line = string.match(text, "^[^\r\n]*") or ""
	return string.match(line, "^%s*(.-)%s*$") or ""
end

return M
