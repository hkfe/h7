local Hooks = h7:GetService("Hooks")
local Input = h7:GetService("Input")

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
	return "pass"
end)

Input:Command("spin", function()
	while true do
	end
end)
