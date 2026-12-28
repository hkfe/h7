--!strict
-- The palettes reach clients as accents.

describe("themes", function()
	it("offers ember and ash, each colouring every tone", function()
		local h = H7Test.new()
		h:Start()
		for _, id in { "ember", "ash" } do
			local accent = h:Accent(id)
			expect(accent):never():toBeNil()
			expect(accent.Kind):toBe("palette")
			local tones = {}
			for _, c in accent.Colors do
				tones[c.Tone] = c.Color
			end
			for _, tone in { "normal", "dim", "accent", "ok", "warn", "error", "bg", "border" } do
				expect(tones[tone]):never():toBeNil()
			end
		end
	end)
end)
