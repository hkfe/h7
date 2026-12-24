--!strict
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Log = h7:GetService("Log")
local Clipboard = h7:GetService("Clipboard")

-- Outside any key or command: nothing is read.
Clipboard:Read({ Id = 1 } :: any):Then(function(text)
	Log:Info("loaded " .. tostring(text))
end)

Input:Command({
	Name = "copy",
	Description = "Copy text: /copy <text>",
	Run = function(inv)
		Clipboard:Copy(inv.Args, inv.Window):Then(function(ok)
			Log:Info("copied " .. tostring(ok))
		end)
	end,
})

Input:Command({
	Name = "paste",
	Description = "Read the clipboard now, and again from a task",
	Run = function(inv)
		-- While the command runs: the window is read.
		Clipboard:Read(inv.Window):Then(function(text)
			Log:Info("pasted " .. tostring(text))
		end)
		-- From a task, after the command: nothing is read.
		Tasks:Spawn(function()
			Log:Info("late " .. tostring((Clipboard:Read(inv.Window):Await())))
		end)
	end,
})

Input:Command({
	Name = "big",
	Description = "Copy 1 MiB and a byte",
	Run = function(inv)
		Clipboard:Copy(string.rep("x", 1024 * 1024 + 1), inv.Window):Then(function(ok, err)
			Log:Info("big " .. tostring(ok) .. " " .. tostring(err and err.code))
		end)
	end,
})

Input:Command({
	Name = "wrong",
	Description = "Copy and read with a string for the window",
	Run = function(_inv)
		local copied, copyErr = pcall(function()
			return Clipboard:Copy("text", "not a window" :: any)
		end)
		local read, readErr = pcall(function()
			return Clipboard:Read("not a window" :: any)
		end)
		Log:Info("wrong " .. tostring(copied) .. " " .. tostring(read))
		Log:Info(tostring(copyErr))
		Log:Info(tostring(readErr))
	end,
})

Input:Command({
	Name = "wait",
	Description = "Await the clipboard in the Run, which H7 refuses",
	Run = function(inv)
		-- A Run is called, not run as a task: Await raises h7/not_async.
		local ok, err = pcall(function()
			return Clipboard:Read(inv.Window):Await()
		end)
		Log:Info("wait " .. tostring(ok) .. " " .. tostring(err))
		local copied, copyErr = pcall(function()
			return Clipboard:Copy("x", inv.Window):Await()
		end)
		Log:Info("wait copy " .. tostring(copied) .. " " .. tostring(copyErr))
	end,
})

-- The idle action runs with nobody at the keys: it reads nothing.
Input:Idle({
	AfterMs = 60000,
	Run = function(inv)
		Clipboard:Read(inv.Window):Then(function(text)
			Log:Info("idle " .. tostring(text))
		end)
	end,
})

Input:Map({
	Action = "paste",
	Keys = "ctrl+y",
	Desc = "Paste",
	Run = function(inv)
		Clipboard:Read(inv.Window):Then(function(text)
			Log:Info("pressed " .. tostring(text))
		end)
	end,
})
