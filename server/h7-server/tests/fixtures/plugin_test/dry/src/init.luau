local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Files = h7:GetService("Files")
local Plugins = h7:GetService("Plugins")
local Threads = h7:GetService("Threads")
local Notify = h7:GetService("Notify")
local Provider = Plugins:Get("provider")

local Said = h7.Root:Value("")

Input:Command("save", function(inv)
	Tasks:Spawn(function()
		local size, e = Files:Write(inv.Args, buffer.fromstring("x"), true):Await()
		Said:Set(if e then "failed: " .. tostring(e.code) else "saved " .. tostring(size))
	end)
end)

-- Writes, reads, then removes: three calls in this order.
Input:Command("tidy", function(inv)
	Tasks:Spawn(function()
		Files:Write(inv.Args .. "/a.txt", buffer.fromstring("a"), false):Await()
		local found = Files:Exists(inv.Args .. "/a.txt"):Await()
		local removed = Files:Remove(inv.Args .. "/b.txt"):Await()
		Said:Set(tostring(found and found.Exists) .. " " .. tostring(removed))
	end)
end)

Input:Command("stat", function(inv)
	Tasks:Spawn(function()
		local found, e = Files:Exists(inv.Args):Await()
		if e then
			Said:Set("failed: " .. tostring(e.code))
		else
			Said:Set(if found and found.Exists then "found" else "missing")
		end
	end)
end)

Input:Command("add", function()
	Tasks:Spawn(function()
		local sum, e = Provider.Add(2, 3):Await()
		Said:Set(if e then "failed" else tostring(sum))
	end)
end)

-- Its grant does not hold notify:send.
Input:Command("ping", function()
	Tasks:Spawn(function()
		local _, e = Notify:Send("dry", "ping"):Await()
		Said:Set(if e then "refused: " .. tostring(e.code) else "sent")
	end)
end)

-- A new thread's folder is looked at: a read.
Threads.Events:Connect({ Kinds = { "created" } }, function(ev)
	Tasks:Spawn(function()
		Files:Exists(ev.Body.Cwd):Await()
	end)
end)

-- Each finished turn is noted in a file.
Threads.Events:Connect({ Kinds = { "turn_ended" } }, function(ev)
	Tasks:Spawn(function()
		Files:Write("/work/app/turns.txt", buffer.fromstring(tostring(ev.Thread)), true):Await()
	end)
end)

Plugins:Export({
	Said = function()
		return Said:Get()
	end,
})
