--!strict
-- The git context sources (plugin API v3 23.3). The person picks one
-- with @diff or @branch; the agent searches and fetches them itself.
--
--   diff     the diff of the thread's folder: staged and unstaged
--            together against HEAD, or one side alone
--   branch   the folder's branch: its upstream, ahead and behind, what
--            changed and the latest commits
--
-- Both read the folder the thread was created in. Outside a repository,
-- or outside your workspaces, a search finds nothing. The sources talk to
-- H7 through Deps, as the PR follower does.

local Segment = require("./segment")

local M = {}

-- Commits a branch item lists.
local COMMITS = 20

export type Choice = { Id: string, Label: string, Detail: string? }

export type Item = { Title: string, Text: string, Kind: string? }

--- What the sources need from H7. Each call answers its value, or nil
--- and why it failed.
export type Deps = {
	--- The folder the thread was created in ("" when it has none).
	folder: (thread: string) -> string,
	--- The folder's status: nil outside a repository, or nil and why.
	status: (folder: string) -> (Segment.Status?, string?),
	--- Runs git in folder: its output, or nil and why (git's own words
	--- when it exits non-zero).
	git: (folder: string, args: { string }) -> (string?, string?),
}

export type Source = {
	Search: (query: string, thread: string) -> { Choice },
	Fetch: (id: string, thread: string) -> Item,
}

local function files(n: number): string
	return if n == 1 then "1 file" else n .. " files"
end

-- Whether a choice matches what the person typed: any part of its id or
-- label, in any case.
local function matches(query: string, choice: Choice): boolean
	if query == "" then
		return true
	end
	local words = string.lower(choice.Id .. " " .. choice.Label)
	return string.find(words, string.lower(query), 1, true) ~= nil
end

local function filter(query: string, choices: { Choice }): { Choice }
	local out = {}
	for _, c in choices do
		if matches(query, c) then
			table.insert(out, c)
		end
	end
	return out
end

-- The thread's folder and its status, or nil when there is nothing to
-- read: no folder, not a repository, or H7 would not read it.
local function repo(deps: Deps, thread: string): (string?, Segment.Status?)
	local folder = deps.folder(thread)
	if folder == "" then
		return nil, nil
	end
	local status = deps.status(folder)
	if not status then
		return nil, nil
	end
	return folder, status
end

-- The folder, or an error a person can act on.
local function needRepo(deps: Deps, thread: string): (string, Segment.Status)
	local folder, status = repo(deps, thread)
	if not folder or not status then
		error("this thread's folder is not in a git repository H7 can read")
	end
	return folder, status
end

local DIFF = { "diff", "--no-color", "--no-ext-diff" }

local function diffArgs(more: { string }): { string }
	local args = table.clone(DIFF)
	for _, a in more do
		table.insert(args, a)
	end
	return args
end

--- The diff source.
function M.diff(deps: Deps): Source
	local function search(query: string, thread: string): { Choice }
		local _, status = repo(deps, thread)
		if not status then
			return {}
		end
		local choices: { Choice } = {}
		if status.Staged > 0 or status.Unstaged > 0 then
			table.insert(choices, {
				Id = "all",
				Label = "staged and unstaged",
				Detail = status.Staged .. " staged, " .. status.Unstaged .. " unstaged",
			})
		end
		if status.Staged > 0 then
			table.insert(choices, { Id = "staged", Label = "staged", Detail = files(status.Staged) })
		end
		if status.Unstaged > 0 then
			table.insert(choices, { Id = "unstaged", Label = "unstaged", Detail = files(status.Unstaged) })
		end
		return filter(query, choices)
	end

	local function fetch(id: string, thread: string): Item
		local folder, status = needRepo(deps, thread)
		local text, why
		local title
		if id == "all" then
			title = "git diff: staged and unstaged"
			text, why = deps.git(folder, diffArgs({ "HEAD" }))
			if not text then
				-- A branch with no commit yet has no HEAD: both sides
				-- against the empty tree read the same.
				local staged = deps.git(folder, diffArgs({ "--cached" }))
				local unstaged = deps.git(folder, diffArgs({}))
				if staged and unstaged then
					text = staged .. unstaged
				end
			end
		elseif id == "staged" then
			title = "git diff: staged"
			text, why = deps.git(folder, diffArgs({ "--cached" }))
		elseif id == "unstaged" then
			title = "git diff: unstaged"
			text, why = deps.git(folder, diffArgs({}))
		else
			error(`git has no diff {id}: its ids are all, staged and unstaged`)
		end
		if not text then
			error("git diff failed: " .. (why or "no answer"))
		end
		if id ~= "staged" and status.Untracked > 0 then
			title ..= ` ({files(status.Untracked)} untracked, not shown)`
		end
		if text == "" then
			text = "no changes\n"
		end
		return { Title = title, Text = text, Kind = "diff" }
	end

	return { Search = search, Fetch = fetch }
end

local function name(status: Segment.Status): string
	return if status.Detached or not status.Branch then "detached" else status.Branch
end

-- Ahead and behind in words: "2 to push, 1 to pull".
local function travel(status: Segment.Status): string?
	local parts = {}
	if status.Ahead > 0 then
		table.insert(parts, status.Ahead .. " to push")
	end
	if status.Behind > 0 then
		table.insert(parts, status.Behind .. " to pull")
	end
	return if #parts > 0 then table.concat(parts, ", ") else nil
end

-- What changed in words: "3 staged, 1 untracked".
local function changes(status: Segment.Status): string?
	local parts = {}
	local function add(n: number, word: string)
		if n > 0 then
			table.insert(parts, n .. " " .. word)
		end
	end
	add(status.Staged, "staged")
	add(status.Unstaged, "unstaged")
	add(status.Untracked, "untracked")
	add(status.Conflicted, "conflicted")
	return if #parts > 0 then table.concat(parts, ", ") else nil
end

local function trim(s: string): string
	return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

--- The branch source: one item, the folder's current branch.
function M.branch(deps: Deps): Source
	local function search(query: string, thread: string): { Choice }
		local _, status = repo(deps, thread)
		if not status then
			return {}
		end
		local where, changed = travel(status), changes(status)
		local detail = if where and changed then where .. ", " .. changed else where or changed
		local choice: Choice = { Id = "current", Label = name(status), Detail = detail }
		return filter(query, { choice })
	end

	local function fetch(id: string, thread: string): Item
		if id ~= "current" then
			error(`git has no branch item {id}: its one id is current`)
		end
		local folder, status = needRepo(deps, thread)
		local lines = {}
		if status.Detached or not status.Branch then
			table.insert(lines, "Branch: none, a detached head")
		else
			table.insert(lines, "Branch: " .. status.Branch)
		end
		local upstream = deps.git(folder, { "rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}" })
		if upstream and trim(upstream) ~= "" then
			local where = travel(status) or "in step"
			table.insert(lines, "Upstream: " .. trim(upstream) .. ", " .. where)
		else
			table.insert(lines, "Upstream: none")
		end
		table.insert(lines, "Changes: " .. (changes(status) or "none"))
		table.insert(lines, "")
		local log, why = deps.git(folder, { "log", "--no-color", "-n", tostring(COMMITS), "--format=%h %s (%an, %ar)" })
		if log and trim(log) ~= "" then
			table.insert(lines, "Latest commits:")
			table.insert(lines, trim(log))
		elseif log then
			table.insert(lines, "Latest commits: none yet")
		else
			table.insert(lines, "Latest commits: not read (" .. (why or "no answer") .. ")")
		end
		return { Title = "git branch: " .. name(status), Text = table.concat(lines, "\n") .. "\n", Kind = "text" }
	end

	return { Search = search, Fetch = fetch }
end

return M
