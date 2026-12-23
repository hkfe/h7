--!strict
-- /wt prune: clear git's records of worktrees whose folder is gone, with
-- git:write and no Exec. The command's thread stands for its folder.
local Input = h7:GetService("Input")
local Git = h7:GetService("Git")

local _wt = Input:Command({
	Name = "wt",
	Description = "Git worktrees",
	Args = "prune",
	Run = function(inv: Invocation)
		local session = inv.Session
		if inv.Args == "prune" and session then
			local _done = Git:PruneWorktrees(session):Then(function(pruned: boolean?, err: H7Error?)
				local _ok: boolean = pruned == true and err == nil
			end)
		end
	end,
})
