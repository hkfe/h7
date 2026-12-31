local Plugins = h7:GetService("Plugins")
local Provider = Plugins:Get("provider")

-- An error's code, or its text when it has none.
local function codeOf(err)
	if type(err) == "table" then
		return err.code
	end
	return tostring(err)
end

Plugins:Export({
	Sum = function(a, b)
		return Provider.Add(a, b):Await()
	end,
	Greet = function(name)
		return Provider.Greet(name):Await()
	end,
	ProviderFails = function()
		local ok, err = pcall(function()
			return Provider.Fail():Await()
		end)
		return if ok then "no error" else codeOf(err)
	end,
	-- stranger is not under [dependencies].
	Undeclared = function()
		local ok, err = pcall(function()
			return Plugins:Get("stranger")
		end)
		return if ok then "no error" else codeOf(err)
	end,
})
