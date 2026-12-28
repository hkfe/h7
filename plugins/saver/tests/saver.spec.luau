--!strict
-- The screensaver: the life rules here, and its screen mount on the 0.6
-- harness below.
local Life = require("../src/life")

describe("life", function()
	it("keeps a blinker blinking", function()
		local life = Life.new(8, 8)
		life.cells = table.create(life.w * life.h, 0)
		-- three in a row across, in the middle of an 8 by 8 grid
		for x = 3, 5 do
			life.cells[4 * life.w + x + 1] = 1
		end
		Life.step(life)
		expect(Life.alive(life)):toBe(3)
		expect(life.cells[3 * life.w + 4 + 1]):toBe(1)
		expect(life.cells[5 * life.w + 4 + 1]):toBe(1)
		Life.step(life)
		expect(life.cells[4 * life.w + 3 + 1]):toBe(1)
		expect(life.gen):toBe(2)
	end)

	it("draws one grid row per cell row, a space where no cell lives", function()
		local life = Life.new(6, 4)
		life.cells = table.create(life.w * life.h, 0)
		life.cells[2 * life.w + 1] = 1
		local rows = Life.grid(life)
		expect(#rows):toBe(4)
		expect(rows[1]):toBe("      ")
		expect(string.sub(rows[3], 1, 1)):never():toBe(" ")
		expect(string.sub(rows[3], 2)):toBe("     ")
	end)
end)

describe("saver on H7", function()
	it("mounts an idle screen whose caption twinkles", function()
		local h = H7Test.new()
		h:Start()
		local m = h:Mount("saver")
		assert(m, "no saver mount")
		expect(m.Slot):toBe("screen")
		expect(m.Show):toBe("idle")
		expect(m.Problem):toBe("")
		local caption: { [string]: any }? = nil
		for _, n in m.Nodes do
			if n.Component == "text" and n.Motion == "twinkle" then
				caption = n
			end
		end
		assert(caption, "no twinkling text")
		expect(caption.Text):toContain("any key")
	end)
end)
