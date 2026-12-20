--!strict
-- The changed-file count (P-GIT-05 "main ●3"): Changed counts each file once.
-- Staged + Unstaged would count a partially staged file twice.
local Git = h7:GetService("Git")

local status: GitStatus? = Git:Watch("/work/h7"):Get()
if status and status.Dirty then
	local _mark: string = "●" .. tostring(status.Changed)
end
