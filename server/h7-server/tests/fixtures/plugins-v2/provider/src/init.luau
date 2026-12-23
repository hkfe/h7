local Plugins = h7:GetService("Plugins")

local count = h7.Root:Value(1)

Plugins:Export({
	Count = count,
	Add = function(n: number): number
		count:Set(count:Get() + n)
		return count:Get()
	end,
})
