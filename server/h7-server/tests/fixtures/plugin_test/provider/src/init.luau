h7:GetService("Plugins"):Export({
	Add = function(a, b)
		return a + b
	end,
	Greet = function(name)
		return "hi " .. name
	end,
	Fail = function()
		error("the provider fails on purpose")
	end,
})
