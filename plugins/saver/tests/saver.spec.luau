--!strict
-- The screensaver.
local Life = require("../src/life")

describe("life", function()
	it("keeps a blinker blinking", function()
		local life = Life.new(4, 2)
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

	it("repeats the simulated characters across a wide window", function()
		local life = Life.new(300, 50)
		expect(life.simColumns):toBe(Life.MAX_COLUMNS)
		expect(life.simRows):toBe(Life.MAX_ROWS)
		local lines = Life.lines(life)
		expect(#lines):toBe(50)
		expect(#lines[1]):toBe(300)
		expect(lines[1][121]):toBe(lines[1][1])
		expect(lines[41]):toEqual(lines[1])
	end)
end)

describe("the saver", function()
	local h: H7TestHarness
	local win: FakeWindow

	beforeEach(function()
		h = H7Test.new()
		local s = h:Session({ Cwd = "/w/h7" })
		win = h:Window({ Session = s, Columns = 60, Rows = 20 })
		h:Start()
	end)

	-- parity: P-SAVER-01
	it("fills the window after the idle wait, with the caption", function()
		expect(win:Front()):toBe("")
		win:Idle()
		local front = win:Front()
		expect(front):toContain("h7 · 1 thread · 0 running · 0 waiting · any key")
		-- The window less the screen's title row.
		expect(#string.split(front, "\n")):toBe(19)
	end)

	-- parity: P-MOTION-03
	it("leads the caption with sparkle's star, still or not", function()
		win:Idle()
		expect(win:Front()):toContain("* h7 · 1 thread")
		win:Press("x")
		h:SetReduced(true)
		win:Idle()
		expect(win:Front()):toContain("* h7 · 1 thread")
	end)

	-- parity: P-SAVER-01
	it("moves on a generation at a time, and any key goes back", function()
		win:Idle()
		local first = win:Front()
		h.Clock:Advance(333)
		expect(win:Front()).never:toBe(first)
		win:Press("x")
		expect(win:Front()):toBe("")
	end)

	-- parity: P-SAVER-02
	it("holds one frame with reduced motion", function()
		h:SetReduced(true)
		win:Idle()
		local first = win:Front()
		h.Clock:Advance(1000)
		expect(win:Front()):toBe(first)
	end)
end)

describe("the saver after half an hour", function()
	-- parity: P-SAVER-02
	it("stops on one frame", function()
		-- A small window: half an hour is 5,400 generations.
		local h = H7Test.new()
		local win = h:Window({ Session = h:Session({ Cwd = "/w/h7" }), Columns = 24, Rows = 8 })
		h:Start()
		win:Idle()
		local frames: { [string]: boolean } = {}
		for _ = 1, 10 do
			h.Clock:Advance(333)
			frames[win:Front()] = true
		end
		h.Clock:Advance(30 * 60 * 1000)
		local still = win:Front()
		h.Clock:Advance(10 * 1000)
		expect(win:Front()):toBe(still)
		-- It was moving before.
		local moved = 0
		for _ in frames do
			moved += 1
		end
		expect(moved > 1):toBe(true)
	end)
end)
