--!strict
-- The choices /model and /mode offered (pure). On H7 0.6 model, effort and
-- mode are catalog Options the TUI shows, so the 0.5 harness specs are gone.
local Choices = require("../src/choices")

local function choice(id: string): any
	return { Id = id, Label = id, Description = "" }
end

describe("choices", function()
	it("finds a choice by id, ignoring case", function()
		local list = { choice("opus"), choice("sonnet") }
		local found = Choices.find(list, "SONNET")
		assert(found)
		expect(found.Id):toBe("sonnet")
		expect(Choices.find(list, "haiku")):toBeNil()
		expect(Choices.ids(list)):toBe("opus, sonnet")
	end)

	it("puts default first and words each effort", function()
		local efforts = Choices.efforts({ Efforts = { choice("default"), choice("high") } } :: any)
		expect(#efforts):toBe(2)
		expect(efforts[1].Id):toBe("default")
		expect(efforts[2].Description):toBe("Thinks it through")
	end)
end)
