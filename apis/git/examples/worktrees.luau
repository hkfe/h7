--!strict
-- /wt lists every worktree with its dirty marker and ahead/behind, even a
-- sibling with no thread (outside $workspace). Dispatch starts a new
-- branch from the fetched upstream, not from local HEAD, so local
-- unpushed commits stay out of it.
local Git = h7:GetService("Git")

local repo = "C:/src/app" -- a thread's folder
local function marker(wt: Worktree): string
	local dirty = if wt.Dirty then "●" .. tostring(wt.Changed or 0) else ""
	return `{wt.Branch or wt.Head} {dirty} ↑{wt.Ahead or 0} ↓{wt.Behind or 0}`
end

local _list = Git:Worktrees(repo):Then(function(list: { Worktree }?, _err: H7Error?)
	for _, wt in list or {} do
		local _line: string = marker(wt)
	end
end)

local _added = Git:Fetch(repo, "origin"):Then(function(fetched: boolean?, _err: H7Error?)
	if fetched then
		local _wt = Git:AddWorktree(repo, "issue-42", "C:/src/app.worktrees/issue-42", "origin/main")
	end
end)
