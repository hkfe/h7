local Tasks = h7:GetService("Tasks")

-- Waits far past its deadline.
return {
	health = function()
		Tasks:Sleep(600000):Await()
		return {}
	end,
}
