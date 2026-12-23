--!nocheck
-- Text renders of UI nodes for the test harness: plain text, no colours,
-- one cell per character. Layout is simple on purpose: a Row joins its
-- children on one line with Gap spaces, a Column stacks them, a Box draws
-- its border at the given width. Tests compare these strings, so keep the
-- output stable.

local M = {}

local BORDERS = {
	round = { "╭", "╮", "╰", "╯", "─", "│" },
	single = { "┌", "┐", "└", "┘", "─", "│" },
	double = { "╔", "╗", "╚", "╝", "═", "║" },
	heavy = { "┏", "┓", "┗", "┛", "━", "┃" },
}

--- Display width: a cell per character.
function M.cols(s: string): number
	return utf8.len(s) or #s
end

--- The first n cells of s.
function M.cut(s: string, n: number): string
	if M.cols(s) <= n then
		return s
	end
	if n <= 0 then
		return ""
	end
	local stop = utf8.offset(s, n + 1)
	return if stop then string.sub(s, 1, stop - 1) else s
end

local function pad(s: string, n: number): string
	local short = n - M.cols(s)
	return if short > 0 then s .. string.rep(" ", short) else M.cut(s, n)
end

--- m:ss, or h:mm:ss from an hour.
function M.elapsed(ms: number): string
	local s = math.max(0, math.floor(ms / 1000))
	if s >= 3600 then
		return string.format("%d:%02d:%02d", s // 3600, (s // 60) % 60, s % 60)
	end
	return string.format("%d:%02d", s // 60, s % 60)
end

local function relative(ms: number): string
	local s = math.max(0, math.floor(ms / 1000))
	if s < 60 then
		return "just now"
	elseif s < 3600 then
		return string.format("%dm ago", s // 60)
	elseif s < 86400 then
		return string.format("%dh ago", s // 3600)
	end
	return string.format("%dd ago", s // 86400)
end

-- ctx: { use = (any) -> any, now = number }
local function prop(ctx, node, key)
	return ctx.use(node.props[key])
end

local function visible(ctx, node): boolean
	return prop(ctx, node, "Visible") ~= false
end

local function children(ctx, node): { any }
	local list = ctx.use(node.props.Children) or {}
	local out = {}
	for _, child in list do
		child = ctx.use(child)
		if type(child) == "table" and child._node and visible(ctx, child) then
			table.insert(out, child)
		end
	end
	return out
end

local INLINE = {}

function INLINE.Text(ctx, node): string
	local text = prop(ctx, node, "Text")
	return if text == nil then "" else tostring(text)
end

function INLINE.Time(ctx, node): string
	local at = prop(ctx, node, "AtMs") or 0
	local format = prop(ctx, node, "Format") or "elapsed"
	if format == "ago" or format == "relative" then
		return relative(ctx.now - at)
	elseif format == "clock" then
		local s = math.floor(at / 1000)
		return string.format("%02d:%02d", (s // 3600) % 24, (s // 60) % 60)
	end
	return M.elapsed(ctx.now - at)
end

function INLINE.Spinner(_ctx, _node): string
	return "⠋"
end

function INLINE.Progress(ctx, node): string
	local width = prop(ctx, node, "Width") or 10
	local p = math.clamp(prop(ctx, node, "Progress") or 0, 0, 1)
	local on = math.floor(p * width + 0.5)
	return string.rep("▰", on) .. string.rep("▱", width - on)
end

function INLINE.Badge(ctx, node): string
	return tostring(prop(ctx, node, "Text") or "")
end

function INLINE.KeyHint(ctx, node): string
	local keys = prop(ctx, node, "Keys") or prop(ctx, node, "Key") or ""
	if type(keys) == "table" then
		keys = table.concat(keys, "/")
	end
	local desc = prop(ctx, node, "Desc") or prop(ctx, node, "Text") or ""
	return if desc == "" then keys else keys .. " " .. desc
end

function INLINE.Spacer(_ctx, _node): string
	return ""
end

local lines

local function joinRow(ctx, node, width): { string }
	local gap = string.rep(" ", prop(ctx, node, "Gap") or 0)
	local parts = {}
	local tall = false
	local blocks = {}
	for _, child in children(ctx, node) do
		local block = lines(ctx, child, width)
		table.insert(blocks, block)
		if #block > 1 then
			tall = true
		end
	end
	if tall then
		-- A Box in a Row: stack instead of drawing side by side.
		local out = {}
		for _, block in blocks do
			for _, line in block do
				table.insert(out, line)
			end
		end
		return out
	end
	for _, block in blocks do
		if block[1] and block[1] ~= "" then
			table.insert(parts, block[1])
		end
	end
	return { table.concat(parts, gap) }
end

local function stack(ctx, node, width): { string }
	local out = {}
	local gap = prop(ctx, node, "Gap") or 0
	for i, child in children(ctx, node) do
		if i > 1 then
			for _ = 1, gap do
				table.insert(out, "")
			end
		end
		for _, line in lines(ctx, child, width) do
			table.insert(out, line)
		end
	end
	return out
end

local function box(ctx, node, width): { string }
	local style = prop(ctx, node, "Border")
	local inner = stack(ctx, node, width - 4)
	local title = prop(ctx, node, "Title")
	local right = prop(ctx, node, "Right")
	local footer = prop(ctx, node, "Footer")
	local b = BORDERS[style or ""]
	if not b then
		local out = {}
		if title then
			table.insert(out, tostring(title))
		end
		for _, line in inner do
			table.insert(out, line)
		end
		return out
	end
	local w = prop(ctx, node, "Width")
	w = if type(w) == "number" then w else width
	if w == math.huge then
		-- In a bar: as wide as the content and the edges need.
		w = 4
		for _, line in inner do
			w = math.max(w, M.cols(line) + 4)
		end
		for _, text in { title, right, footer } do
			if text then
				w = math.max(w, M.cols(tostring(text)) + 6)
			end
		end
	end
	local h, v = b[5], b[6]
	local function edge(left: string, l: string?, r: string?, close: string): string
		local head = if l then left .. h .. " " .. l .. " " else left .. h
		local tail = if r then " " .. r .. " " .. h .. close else h .. close
		local fill = w - M.cols(head) - M.cols(tail)
		if fill < 0 then
			head = M.cut(head, math.max(0, w - M.cols(tail) - 1))
			fill = w - M.cols(head) - M.cols(tail)
		end
		return head .. string.rep(h, math.max(0, fill)) .. tail
	end
	local out = { edge(b[1], title and tostring(title), right and tostring(right), b[2]) }
	for _, line in inner do
		table.insert(out, v .. " " .. pad(line, w - 4) .. " " .. v)
	end
	table.insert(out, edge(b[3], nil, footer and tostring(footer), b[4]))
	return out
end

local BLOCK = {}

BLOCK.Row = joinRow
BLOCK.Column = stack
BLOCK.Stack = stack
BLOCK.Box = box

function BLOCK.Markdown(ctx, node, _width): { string }
	return string.split(tostring(prop(ctx, node, "Text") or ""), "\n")
end

function BLOCK.Code(ctx, node, _width): { string }
	return string.split(tostring(prop(ctx, node, "Text") or prop(ctx, node, "Code") or ""), "\n")
end

function BLOCK.Diff(ctx, node, _width): { string }
	return string.split(tostring(prop(ctx, node, "Text") or ""), "\n")
end

-- The first line of a node or a string, for a cell, a glyph or a mark.
local function inline(ctx, value): string
	value = ctx.use(value)
	if value == nil then
		return ""
	elseif type(value) == "table" and value._node then
		return lines(ctx, value, math.huge)[1] or ""
	end
	return tostring(value)
end

-- A picker row: "› " on the selected one, two spaces of indent per depth,
-- then its mark, its glyph and its text; "(dim)" after a dimmed row.
local function pickerLine(ctx, item, selected, text: string): string
	local parts = {}
	for _, key in { "Mark", "Glyph" } do
		local shown = inline(ctx, item[key])
		if shown ~= "" then
			table.insert(parts, shown)
		end
	end
	table.insert(parts, text)
	local line = string.rep("  ", item.Depth or 0) .. table.concat(parts, " ")
	if item.Dim then
		line ..= " (dim)"
	end
	local mark = if selected ~= nil and selected == item.Id then "› " else "  "
	return mark .. line
end

function BLOCK.List(ctx, node, _width): { string }
	local out = {}
	local selected = prop(ctx, node, "Selected")
	for _, item in ctx.use(node.props.Items) or {} do
		item = ctx.use(item)
		local text = if item.Content ~= nil then inline(ctx, item.Content) else tostring(ctx.use(item.Text) or item.Id or "")
		table.insert(out, pickerLine(ctx, item, selected, text))
	end
	if #out == 0 and prop(ctx, node, "Empty") then
		return { tostring(prop(ctx, node, "Empty")) }
	end
	return out
end

-- Cells in column order, empty ones left out, two spaces apart.
function BLOCK.Table(ctx, node, _width): { string }
	local out = {}
	local selected = prop(ctx, node, "Selected")
	local columns = node.props.Columns
	for _, row in ctx.use(node.props.Rows) or {} do
		row = ctx.use(row)
		local cells = {}
		local given = ctx.use(row.Cells) or row
		if columns then
			-- In column order, as H7 lays them out; empty cells left out.
			for _, column in columns do
				local cell = ctx.use(given[column.Key])
				local text = if type(cell) == "table" then table.concat(lines(ctx, cell, math.huge), " ") elseif cell ~= nil then tostring(cell) else ""
				if text ~= "" then
					table.insert(cells, text)
				end
			end
		else
			for _, cell in given do
				table.insert(cells, tostring(ctx.use(cell)))
			end
		end
		table.insert(out, pickerLine(ctx, row, selected, table.concat(cells, "  ")))
	end
	if #out == 0 and prop(ctx, node, "Empty") then
		return { tostring(prop(ctx, node, "Empty")) }
	end
	return out
end

function BLOCK.Tree(ctx, node, _width): { string }
	local out = {}
	local function walk(items, depth)
		for _, item in ctx.use(items) or {} do
			table.insert(out, string.rep("  ", depth) .. tostring(ctx.use(item.Text) or ""))
			walk(item.Children, depth + 1)
		end
	end
	walk(node.props.Nodes or node.props.Items, 0)
	return out
end

function BLOCK.Tabs(ctx, node, _width): { string }
	local titles = {}
	for _, tab in ctx.use(node.props.Tabs) or {} do
		table.insert(titles, tostring(tab.Title))
	end
	return { table.concat(titles, " │ ") }
end

--- A node as lines, at most width cells wide where the node has a width.
function lines(ctx, node, width): { string }
	node = ctx.use(node)
	if node == nil then
		return {}
	end
	if type(node) ~= "table" or not node._node then
		return { tostring(node) }
	end
	if not visible(ctx, node) then
		return {}
	end
	local inline = INLINE[node._node]
	if inline then
		return { inline(ctx, node) }
	end
	local block = BLOCK[node._node]
	if block then
		return block(ctx, node, width)
	end
	-- Form fields and anything new: their label and value.
	local label = prop(ctx, node, "Label") or prop(ctx, node, "Title") or node._node
	local value = prop(ctx, node, "Value") or prop(ctx, node, "Text")
	return { if value ~= nil then tostring(label) .. ": " .. tostring(value) else "[" .. tostring(label) .. "]" }
end

M.lines = lines

return M
