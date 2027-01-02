local Context = h7:GetService("Context")
local Tasks = h7:GetService("Tasks")

Context:Provide("notes", {
	Search = function(query: string, thread: string)
		local out = {}
		for n = 1, 60 do
			table.insert(out, { Id = "n" .. n, Label = query .. " " .. n, Detail = thread })
		end
		return out
	end,
	Fetch = function(id: string, thread: string)
		if id == "big" then
			return { Title = "Big", Text = string.rep("x", 70000), Kind = "log" }
		end
		return { Text = "note " .. id }
	end,
})

Context:Provide("broken", {
	Search = function()
		error("the index is gone")
	end,
	Fetch = function()
		error("the note is gone")
	end,
})

Context:Provide("slow", {
	Search = function()
		Tasks:Sleep(60000):Await()
		return {}
	end,
	Fetch = function()
		Tasks:Sleep(60000):Await()
		return { Text = "late" }
	end,
})
