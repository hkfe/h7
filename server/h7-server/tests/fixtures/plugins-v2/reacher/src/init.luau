local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Presence = h7:GetService("Presence")
local Clipboard = h7:GetService("Clipboard")

local status = h7.Root:Value("none")
local copied = h7.Root:Value("none")
local pasted = h7.Root:Value("none")
local late = h7.Root:Value("none")
local discord = nil

UI:Segment({
	Id = "reach",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "presence " .. use(status) .. " copied " .. use(copied) .. " pasted " .. use(pasted) .. " late " .. use(late)
			end),
		})
	end,
})

Input:Command({
	Name = "show",
	Run = function(inv)
		discord = discord or Presence:Connect({ Provider = "discord", AppId = "999" })
		discord:Set({ Details = inv.Args, State = "Working" })
		status:Set("set")
	end,
})

Input:Command({
	Name = "copy",
	Run = function(inv)
		Tasks:Spawn(function()
			local ok = Clipboard:Copy(inv.Args, inv.Window):Await()
			copied:Set(tostring(ok))
		end)
	end,
})

Input:Command({
	Name = "paste",
	Run = function(inv)
		-- While the command runs: the window is asked.
		Clipboard:Read(inv.Window):Then(function(text)
			pasted:Set(tostring(text))
		end)
		-- From a task, after the command: nothing is read.
		Tasks:Spawn(function()
			late:Set(tostring(Clipboard:Read(inv.Window):Await()))
		end)
	end,
})
