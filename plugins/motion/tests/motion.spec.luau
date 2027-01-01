--!strict
local Spec = require("../src/spec")

describe("presets", function()
	it("are the four plugin UI can name, each once", function()
		local names = {}
		for _, p in Spec.presets do
			table.insert(names, p.name)
			expect(#p.use > 0):toBe(true)
		end
		expect(names):toEqual({ "spin", "twinkle", "pulse", "sweep" })
	end)
end)

describe("ease", function()
	it("follows its curve and holds the ends", function()
		expect(Spec.ease("linear", 0.25)):toBe(0.25)
		expect(Spec.ease("standard", 0)):toBe(0)
		expect(Spec.ease("standard", 1)):toBe(1)
		expect(string.format("%.2f", Spec.ease("standard", 0.5))):toBe("0.78")
		expect(Spec.ease("nonsense", 2)):toBe(1)
	end)
end)
