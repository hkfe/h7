--!strict
local Title = require("../src/title")

describe("Title.of", function()
	it("is the trimmed name", function()
		expect(Title.of("  spike ")):toBe("spike")
	end)

	it("is nil with no name, so the thread picks fork: <name>", function()
		expect(Title.of("")):toBeNil()
		expect(Title.of(nil)):toBeNil()
		expect(Title.of("   ")):toBeNil()
	end)
end)
