local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Git = h7:GetService("Git")

Input:Command({
	Name = "prune",
	Description = "Clear the records of this thread's gone worktrees",
	Run = function(inv)
		Git:PruneWorktrees(inv.Session):Then(function(ok, err)
			UI:Toast(inv.Window, "pruned " .. tostring(ok) .. " " .. (if err then err.code else "-"))
		end)
	end,
})
