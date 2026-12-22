--!strict
-- The changed-file count (P-GIT-05 "main ●3"): Changed counts each file once.
-- Staged + Unstaged would count a partially staged file twice.
-- The git sample grants ui, settings and git:read, not sessions:read, so it
-- passes the window's Session, never session.Cwd (which needs read).
local Git = h7:GetService("Git")
local Settings = h7:GetService("Settings")

local function mark(win: Window): string?
	local session = win.Session:Get()
	if not session then
		return nil
	end
	local status: GitStatus? = Git:Watch(session):Get()
	if not status or not status.Dirty then
		return nil
	end
	if Settings:For(session):Bool("show_counts"):Get() then
		return "●" .. tostring(status.Changed)
	end
	return "●"
end

local _mark = mark
