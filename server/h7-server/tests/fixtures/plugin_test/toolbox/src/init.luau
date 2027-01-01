local Tools = h7:GetService("Tools")
local Tasks = h7:GetService("Tasks")

Tools:Handle("echo", function(input, cx)
	return "echo: " .. input.text .. " in " .. (cx.Thread or "no thread")
end)

Tools:Handle("count", function(input)
	local n = 0
	for _ in string.gmatch(input.text, "%S+") do
		n += 1
	end
	return { Json = { words = n } }
end)

Tools:Handle("nope", function()
	return { Error = "no, not today" }
end)

Tools:Handle("busy", function()
	Tasks:Sleep(60000):Await()
	print("busy woke after its timeout")
	return "too late"
end)

Tools:Handle("broken", function()
	error("the index was nil")
end)

Tools:Handle("limited", function()
	error(h7:Error("rate_limited", { seconds = 30 }))
end)

Tools:Handle("odd", function()
	return { Text = "a", Json = "b" }
end)
