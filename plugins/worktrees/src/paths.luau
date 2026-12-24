--!strict
-- Branch names and worktree folders.

local M = {}

--- A branch name /wt accepts: git's rules, kept strict (no option-like or
--- odd names; the Git service checks again).
function M.validBranch(name: string): boolean
	return #name >= 1
		and #name <= 100
		and string.match(name, "^[%w][%w._/-]*$") ~= nil
		and not string.find(name, "..", 1, true)
		and not string.find(name, "//", 1, true)
		and not string.find(name, "/.", 1, true)
		and not string.find(name, ".lock/", 1, true)
		and name ~= "HEAD"
		and string.sub(name, -1) ~= "/"
		and string.sub(name, -1) ~= "."
		and string.sub(name, -5) ~= ".lock"
end

--- / only, no . or .. parts, no trailing slash.
function M.clean(path: string): string
	local p = string.gsub(path, "\\", "/")
	local root = string.match(p, "^%a:/") or string.match(p, "^/") or ""
	local parts: { string } = {}
	for part in string.gmatch(string.sub(p, #root + 1), "[^/]+") do
		if part == ".." then
			if #parts > 0 and parts[#parts] ~= ".." then
				table.remove(parts)
			elseif root == "" then
				table.insert(parts, part)
			end
		elseif part ~= "." then
			table.insert(parts, part)
		end
	end
	return root .. table.concat(parts, "/")
end

local function absolute(path: string): boolean
	return string.match(path, "^[/\\]") ~= nil or string.match(path, "^%a:[/\\]") ~= nil
end

--- The folder for branch's worktree: <main>.worktrees/<branch>, or
--- <dir>/<repo>/<branch> with the dir setting (a relative dir starts at
--- the main repository). Slashes in the branch become dashes.
function M.worktree(main: string, branch: string, dir: string?): string
	main = M.clean(main)
	local base = main .. ".worktrees"
	if dir and dir ~= "" then
		local repo = string.match(main, "[^/]+$") or main
		local root = if absolute(dir) then dir else main .. "/" .. dir
		base = M.clean(root) .. "/" .. repo
	end
	return base .. "/" .. (string.gsub(branch, "/", "-"))
end

return M
