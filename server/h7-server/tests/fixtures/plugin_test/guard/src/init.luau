local Hooks = h7:GetService("Hooks")

Hooks:On("tool.check", function(req)
	if req.Kind == "run" and string.find(req.InputJson, "git push", 1, true) then
		return { Deny = "tests are red" }
	end
	if req.Tool == "careful" then
		return { Ask = "look first", Offer = { "thread" } }
	end
	if req.Tool == "quiet" then
		return { Pass = true, Offer = "none" }
	end
	if req.Tool == "unsure" then
		return "ask"
	end
	if req.Tool == "odd" then
		return { Continue = "go on" }
	end
	if req.Tool == "boom" then
		error("the guard broke")
	end
	return "pass"
end)

Hooks:On("turn.on_stop", function(req)
	if string.find(req.LastText, "TODO", 1, true) then
		return { Continue = "finish the list" }
	end
	return "pass"
end)
