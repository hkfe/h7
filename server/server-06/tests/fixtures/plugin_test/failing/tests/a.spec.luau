describe("math", function()
	it("passes", function()
		expect(1 + 1):toBe(2)
	end)

	it("fails on purpose", function()
		expect(1):toBe(2)
	end)
end)
