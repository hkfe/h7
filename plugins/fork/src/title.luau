--!strict
-- The title /fork gives the new thread: the name typed, else none (the
-- thread names it "fork: <this chat's name>").

local M = {}

function M.of(args: string?): string?
	local line = string.match(args or "", "^[^\r\n]*") or ""
	local name = string.match(line, "^%s*(.-)%s*$") or ""
	return if name ~= "" then name else nil
end

return M
