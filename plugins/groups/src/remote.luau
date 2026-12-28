--!strict
-- A repository's label from its origin URL.

local M = {}

--- "https://github.com/acme/api.git" or "git@github.com:acme/api" -> "acme/api".
--- Never a user, password, query or fragment from the URL.
function M.name(url: string): string?
	url = string.match(url, "^[^?#%s]*") or ""
	local path = string.match(url, "^%a[%w+.-]*://[^/]+/(.+)$")
	if not path and not string.find(url, "://", 1, true) then
		path = string.match(url, "^[^/:]+:(.+)$")
	end
	if not path then
		return nil
	end
	path = string.gsub(path, "^/+", "")
	path = string.gsub(path, "%.git/*$", "")
	path = string.gsub(path, "/+$", "")
	local owner, name = string.match(path, "([^/]+)/([^/]+)$")
	if owner and name then
		return owner .. "/" .. name
	end
	return if path ~= "" then path else nil
end

return M
