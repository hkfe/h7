--!strict
-- Conway's Game of Life on a torus, as the rows of a grid node.

local M = {}

export type Life = {
	cells: { number },
	spare: { number },
	w: number,
	h: number,
	gen: number,
}

--- A world of `w` by `h` cells, seeded.
function M.new(w: number, h: number): Life
	local life: Life = {
		cells = {},
		spare = {},
		w = w,
		h = h,
		gen = 0,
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

--- The cells as a grid node's rows (spec 9.6): one string per row, one
--- character per cell, a space where none lives. A live cell is "a" near
--- the middle row, "b" further out and "c" at the edges, so the client
--- can draw it brighter towards the middle.
function M.grid(life: Life): { string }
	local w, h, cells = life.w, life.h, life.cells
	local out = table.create(h, "")
	local row = table.create(w, " ")
	for y = 0, h - 1 do
		local v = 1 - math.abs(y - h / 2) / (h / 2)
		local mark = if v > 0.66 then "a" elseif v > 0.33 then "b" else "c"
		for x = 0, w - 1 do
			row[x + 1] = if cells[y * w + x + 1] == 1 then mark else " "
		end
		out[y + 1] = table.concat(row)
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
