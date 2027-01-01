describe("health", function()
	it("gives its items with the class of each code", function()
		local h = H7Test.new()
		h:Start()
		local items = h:Health()
		expect(#items):toBe(2)
		expect(items[1]):toEqual({ Level = "ok", Text = "ready" })
		expect(items[2]):toEqual({
			Level = "error",
			Text = "offline",
			Next = "check your connection",
			Code = "healthy/offline",
			Class = "network",
		})
	end)
end)
