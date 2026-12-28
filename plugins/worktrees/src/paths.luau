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

--- The folder for branch's worktree: <main>/.worktrees/<branch>, inside
--- the repository so it stays in the workspace. Slashes in the branch
--- become dashes.
function M.worktree(main: string, branch: string): string
	return M.clean(main) .. "/.worktrees/" .. (string.gsub(branch, "/", "-"))
end

--- Whether path is folder or inside it.
function M.inside(path: string, folder: string): boolean
	local p, f = M.clean(path), M.clean(folder)
	return p == f or string.sub(p, 1, #f + 1) == f .. "/"
end

return M
