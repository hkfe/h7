local Hooks = h7:GetService("Hooks")
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")

Hooks:On("tool.check", function(req)
	if req.Kind == "run" and string.find(req.InputJson, "git push", 1, true) then
		return { Deny = "tests are red" }
	end
	if req.Tool == "careful" then
		return { Ask = "look first", Offer = { "thread" } }
	end
	if req.Tool == "boom" then
		error("the guard broke")
	end
	if req.Tool == "hold" then
		-- Holds the call until the guard goes.
		print("holding")
		Tasks:Sleep(600000):Await()
	end
	return "pass"
end)

Input:Command("spin", function()
	while true do
	end
end)
