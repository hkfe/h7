--!strict

describe("hello", function()
	local h

	beforeEach(function()
		h = H7Test.new()
		h:Stub("Notices", "Raise", "n1")
		h:Start()
	end)

	it("greets by name", function()
		h:Command("hello", "Sam")
		local calls = h:Calls("Notices")
		expect(#calls):toBe(1)
		expect(calls[1].Args.Message):toBe("Hello Sam")
	end)

	it("greets without a name", function()
		h:Command("hello")
		expect(h:Calls("Notices")[1].Args.Message):toBe("Hello there")
	end)
end)
