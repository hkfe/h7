local Schedule = h7:GetService("Schedule")
local Thread = h7:GetService("Thread")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Plugins = h7:GetService("Plugins")

-- What each run did, one line each.
local Runs: { string } = {}

-- An error's code, or its text when it has none. A thrown error is text
-- that starts with its code.
local function codeOf(err): string
	if type(err) == "table" then
		return err.code
	end
	local text = tostring(err)
	return string.match(text, "h7/[%w_]+") or text
end

Schedule:On("refresh", function(run)
	table.insert(Runs, run.Name .. " missed " .. tostring(run.Missed))
end)

Schedule:On("asks", function()
	local ok, err = pcall(function()
		return UI:Ask({ Form = "confirm", Question = "Go on?" })
	end)
	table.insert(Runs, "ask " .. (if ok then "opened" else codeOf(err)))
	ok, err = pcall(function()
		return Thread:At("h7://you/laptop/thread/1"):Send("hi", {})
	end)
	table.insert(Runs, "send " .. (if ok then "sent" else codeOf(err)))
end)

-- It catches what its wait raises, so only a hard stop ends it.
Schedule:On("slow", function()
	table.insert(Runs, "slow started")
	pcall(function()
		Tasks:Sleep(60000):Await()
	end)
	table.insert(Runs, "slow ended")
end)

Plugins:Export({
	-- Sets the job `name` to run every minute.
	Arm = function(name)
		local job, err = Schedule:Set(name, { EveryMs = 60000 }):Await()
		return if err then codeOf(err) else job.Name
	end,
	-- A handler for a job plugin.toml does not declare.
	Undeclared = function()
		local ghost = "ghost"
		local ok, err = pcall(function()
			Schedule:On(ghost, function() end)
		end)
		return if ok then "no error" else codeOf(err)
	end,
	Jobs = function()
		local jobs = Schedule:List():Await()
		local names = {}
		for _, job in jobs do
			table.insert(names, job.Name)
		end
		return table.concat(names, " ")
	end,
	Runs = function()
		return table.concat(Runs, "\n")
	end,
})
