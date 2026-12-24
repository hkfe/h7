--!strict
-- Two threads in one folder can have different environments (one opened from
-- a shell with a venv, one without). A timer has no invoking thread, so it
-- names each thread with Session; Cwd alone never picks one.
local Exec = h7:GetService("Exec")
local Workspace = h7:GetService("Workspace")
local Tasks = h7:GetService("Tasks")

local _timer = Tasks:Every(60000, function()
	for _, folder in Workspace.Folders:Get() do
		for _, session in folder.Sessions do
			local _version = Exec:Run({ Program = "python", Args = { "--version" }, Session = session })
		end
	end
end)
