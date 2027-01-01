local Plugins = h7:GetService("Plugins")
local Motion = Plugins:Get("motion")

Plugins:Export({
	Ease = function(name, x)
		return Motion.Ease(name, x):Await()
	end,
})
