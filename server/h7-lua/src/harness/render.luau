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
	if type(keys) == "table" and type(keys[1]) == "table" then
		-- KeyHintProps: { { key, desc } }, as "enter open · esc back".
		local parts = {}
		for _, pair in keys do
			table.insert(parts, table.concat(pair, " "))
		end
		return table.concat(parts, " · ")
	end
	if type(keys) == "table" then
		keys = table.concat(keys, "/")
	end
	local desc = prop(ctx, node, "Desc") or prop(ctx, node, "Text") or ""
	return if desc == "" then keys else keys .. " " .. desc
end

-- The label, then the value, or the placeholder while it is empty.
function INLINE.TextField(ctx, node): string
	local value = prop(ctx, node, "Value")
	if value == nil or value == "" then
		value = prop(ctx, node, "Placeholder") or ""
	end
	return tostring(prop(ctx, node, "Label") or "") .. " " .. tostring(value)
end

-- A check box, then the label.
function INLINE.Toggle(ctx, node): string
	local mark = if prop(ctx, node, "Value") then "[x]" else "[ ]"
	return mark .. " " .. tostring(prop(ctx, node, "Label") or "")
end

function INLINE.NumberField(ctx, node): string
	return tostring(prop(ctx, node, "Label") or "") .. " " .. tostring(prop(ctx, node, "Value") or "")
end

-- The label, then the chosen option's label.
function INLINE.Select(ctx, node): string
	local value = prop(ctx, node, "Value")
	local shown = value
	for _, option in prop(ctx, node, "Options") or {} do
		if option.Value == value then
			shown = option.Label
		end
	end
	return tostring(prop(ctx, node, "Label") or "") .. " " .. tostring(shown or "")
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

-- A Form: its fields, one a line. The submit button is not drawn.
function BLOCK.Form(ctx, node, width): { string }
	local fields = ctx.use(node.props.Fields) or {}
	if type(fields) == "table" and fields._node then
		fields = { fields }
	end
	return stack(ctx, { props = { Children = fields } }, width)
end

function BLOCK.Markdown(ctx, node, _width): { string }
	return string.split(tostring(prop(ctx, node, "Text") or ""), "\n")
end

function BLOCK.Code(ctx, node, _width): { string }
	return string.split(tostring(prop(ctx, node, "Text") or prop(ctx, node, "Code") or ""), "\n")
end

function BLOCK.Diff(ctx, node, _width): { string }
	return string.split(tostring(prop(ctx, node, "Text") or ""), "\n")
end

-- A cell, glyph or mark: text, or a node drawn on one line.
local function cellText(ctx, value): string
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
		local shown = cellText(ctx, item[key])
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
		-- An item draws its Content (ListItem), every line of it; Text and
		-- Id are fallbacks.
		local text = if item.Content ~= nil
			then table.concat(lines(ctx, item.Content, math.huge), " ")
			else tostring(ctx.use(item.Text) or item.Id or "")
		table.insert(out, pickerLine(ctx, item, selected, text))
	end
	if #out == 0 and prop(ctx, node, "Empty") then
		return { tostring(prop(ctx, node, "Empty")) }
	end
	return out
end

local function rtrim(s: string): string
	return (string.gsub(s, "%s+$", ""))
end

-- With Columns: a row per line, the cells padded to their column's widest
-- (right-aligned when the column says so; a Flex column is not padded), "  " between columns, after
-- "▶ " on the selected row (the Selected one, else the first that is not
-- a heading, as the TUI does), the mark column when a row has a mark, two
-- spaces of indent per depth and the glyph column when a row has a glyph;
-- "(dim)" after a dimmed row. Without rows, the Empty text.
function BLOCK.Table(ctx, node, _width): { string }
	local rows = {}
	for _, row in ctx.use(node.props.Rows) or {} do
		table.insert(rows, ctx.use(row))
	end
	local columns = ctx.use(node.props.Columns)
	if columns == nil then
		local out = {}
		for _, row in rows do
			local cells = {}
			for _, cell in ctx.use(row.Cells) or row do
				table.insert(cells, cellText(ctx, cell))
			end
			table.insert(out, table.concat(cells, "  "))
		end
		return out
	end
	if #rows == 0 then
		local empty = prop(ctx, node, "Empty")
		return if empty ~= nil then { tostring(empty) } else {}
	end
	local grid = {}
	if prop(ctx, node, "Header") then
		local titles = {}
		for _, col in columns do
			table.insert(titles, col.Title or col.Key)
		end
		table.insert(grid, { cells = titles, header = true })
	end
	local selected = prop(ctx, node, "Selected")
	local at = nil
	local glyphs, marks = false, false
	for i, row in rows do
		if not row.Heading and row.Id == selected then
			at = i
		end
		glyphs = glyphs or row.Glyph ~= nil
		marks = marks or row.Mark ~= nil
	end
	for i, row in rows do
		if at == nil and not row.Heading then
			at = i
		end
		local cells = {}
		for _, col in columns do
			table.insert(cells, cellText(ctx, (ctx.use(row.Cells) or {})[col.Key]))
		end
		table.insert(grid, { cells = cells, row = row, i = i })
	end
	local widths = {}
	for _, line in grid do
		for c, text in line.cells do
			widths[c] = math.max(widths[c] or 0, M.cols(text))
		end
	end
	local out = {}
	for _, line in grid do
		local lead = if line.i ~= nil and line.i == at then "▶ " else "  "
		if marks then
			local mark = if line.row then cellText(ctx, line.row.Mark) else ""
			lead ..= pad(mark, 1) .. " "
		end
		if line.row and line.row.Depth then
			lead ..= string.rep("  ", line.row.Depth)
		end
		if glyphs then
			local glyph = if line.row then cellText(ctx, line.row.Glyph) else ""
			lead ..= pad(glyph, 1) .. " "
		end
		local parts = {}
		for c, text in line.cells do
			-- A Flex column's width is the window's to give: not padded.
			local short = if columns[c].Flex then 0 else widths[c] - M.cols(text)
			if columns[c].Align == "right" then
				table.insert(parts, string.rep(" ", short) .. text)
			else
				table.insert(parts, text .. string.rep(" ", short))
			end
		end
		local text = rtrim(lead .. table.concat(parts, "  "))
		if line.row and line.row.Dim then
			text ..= " (dim)"
		end
		table.insert(out, text)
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

-- The titles on one line, as the TUI draws them without colour: the
-- selected one (else the first) in brackets, each badge after its title;
-- then the content.
function BLOCK.Tabs(ctx, node, width): { string }
	local tabs = ctx.use(node.props.Tabs) or {}
	local selected = prop(ctx, node, "Selected")
	local at = 1
	for i, tab in tabs do
		if tab.Id == selected then
			at = i
		end
	end
	local titles = {}
	for i, tab in tabs do
		local title = tostring(tab.Title)
		local badge = ctx.use(tab.Badge)
		if badge ~= nil then
			title ..= " " .. tostring(badge)
		end
		table.insert(titles, if i == at then "[" .. title .. "]" else " " .. title .. " ")
	end
	local out = { rtrim(table.concat(titles)) }
	for _, line in lines(ctx, node.props.Content, width) do
		table.insert(out, line)
	end
	return out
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
