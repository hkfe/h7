--!strict
-- Conway's Game of Life on a torus, drawn in braille dots (each character
-- is 2 by 4 cells).

local M = {}

export type Life = {
	cells: { number },
	spare: { number },
	w: number,
	h: number,
	gen: number,
	columns: number,
	rows: number,
	simColumns: number,
	simRows: number,
}

-- The most characters simulated, across and down: a larger window repeats
-- them (the grid wraps around, so the copies meet without a seam).
M.MAX_COLUMNS, M.MAX_ROWS = 120, 40

--- A world for a window of `columns` by `rows` characters, seeded.
function M.new(columns: number, rows: number): Life
	local simColumns = math.min(columns, M.MAX_COLUMNS)
	local simRows = math.min(rows, M.MAX_ROWS)
	local life: Life = {
		cells = {},
		spare = {},
		w = simColumns * 2,
		h = simRows * 4,
		gen = 0,
		columns = columns,
		rows = rows,
		simColumns = simColumns,
		simRows = simRows,
	}
	M.seed(life)
	return life
end

--- New random cells, denser in soft blobs.
function M.seed(life: Life)
	local w, h = life.w, life.h
	local cells = table.create(w * h, 0)
	local phase = math.random() * 6.28
	for y = 0, h - 1 do
		for x = 0, w - 1 do
			local blob = 0.5 + 0.5 * math.sin(x / 17 + phase) * math.cos(y / 11)
			if math.random() < 0.34 * blob then
				cells[y * w + x + 1] = 1
			end
		end
	end
	life.cells = cells
	if #life.spare ~= w * h then
		life.spare = table.create(w * h, 0)
	end
	life.gen = 0
end

--- One generation on.
function M.step(life: Life)
	local w, h, cells = life.w, life.h, life.cells
	local nxt = life.spare
	for y = 0, h - 1 do
		local up = ((y - 1) % h) * w
		local mid = y * w
		local down = ((y + 1) % h) * w
		for x = 0, w - 1 do
			local l = (x - 1) % w + 1
			local c = x + 1
			local r = (x + 1) % w + 1
			local n = cells[up + l]
				+ cells[up + c]
				+ cells[up + r]
				+ cells[mid + l]
				+ cells[mid + r]
				+ cells[down + l]
				+ cells[down + c]
				+ cells[down + r]
			nxt[mid + c] = if n == 3 or (n == 2 and cells[mid + c] == 1) then 1 else 0
		end
	end
	life.spare = cells
	life.cells = nxt
	life.gen += 1
end

local DOTS = { { 0x01, 0x08 }, { 0x02, 0x10 }, { 0x04, 0x20 }, { 0x40, 0x80 } }

-- One simulated row of characters: braille for live cells, spaces elsewhere.
local function simRow(life: Life, row: number): { string }
	local w, cells = life.w, life.cells
	local out = table.create(life.simColumns, " ")
	for col = 0, life.simColumns - 1 do
		local bits = 0
		for dy = 0, 3 do
			local base = (row * 4 + dy) * w + col * 2 + 1
			if cells[base] == 1 then
				bits += DOTS[dy + 1][1]
			end
			if cells[base + 1] == 1 then
				bits += DOTS[dy + 1][2]
			end
		end
		if bits > 0 then
			out[col + 1] = utf8.char(0x2800 + bits)
		end
	end
	return out
end

--- The window's rows as characters, the simulated ones repeated.
function M.lines(life: Life): { { string } }
	local sims: { { string } } = {}
	local out: { { string } } = table.create(life.rows)
	for r = 0, life.rows - 1 do
		local i = r % life.simRows + 1
		local sim = sims[i]
		if not sim then
			sim = simRow(life, i - 1)
			sims[i] = sim
		end
		if life.columns == life.simColumns then
			out[r + 1] = sim
		else
			local row: { string } = table.create(life.columns, " ")
			for col = 0, life.columns - 1 do
				row[col + 1] = sim[col % life.simColumns + 1]
			end
			out[r + 1] = row
		end
	end
	return out
end

--- How many cells live.
function M.alive(life: Life): number
	local n = 0
	for _, cell in life.cells do
		n += cell
	end
	return n
end

return M
