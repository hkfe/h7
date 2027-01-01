--!strict
local Name = require("../src/name")

describe("Name.clean", function()
	it("trims the name", function()
		expect(Name.clean("  notes  ")):toBe("notes")
	end)

	it("keeps the first line only", function()
		expect(Name.clean("notes\nmore")):toBe("notes")
	end)

	it("is empty for spaces", function()
		expect(Name.clean("   ")):toBe("")
	end)
end)
