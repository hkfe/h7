--!strict
-- The screensaver.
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

describe("the saver", function()
	it("mounts an idle screen with the life grid", function()
		local h = H7Test.new()
		h:Start()
		local mount = h:Mount("saver")
		expect(mount):never():toBeNil()
		expect(mount.Slot):toBe("screen")
		expect(mount.Show):toBe("idle")
		local grid = mount.Nodes[2]
		expect(grid.Component):toBe("grid")
		expect(grid.Pixels):toBe(true)
		expect(#grid.Cells):toBe(60)
	end)

	it("draws the next generation as time goes on", function()
		local h = H7Test.new()
		h:Start()
		local before = h:Mount("saver").Nodes[2].Cells
		h:Advance(500)
		local after = h:Mount("saver").Nodes[2].Cells
		expect(after):never():toEqual(before)
	end)
end)
