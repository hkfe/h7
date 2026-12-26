-- The Luau half of plugin UI (ui/mod.rs), ported from 0.5's
-- plugins_v2/views.rs HELPERS: the components as nodes, their props
-- resolved to the wire form, and what a client's event on a node does.
-- 0.5's windows, floats, segments, decorations and rows are gone: a
-- plugin's UI is its surfaces (spec 9.3). mod.rs replaces MAX_DEPTH with
-- the number before loading, and passes `peek`: it reads a live value
-- (a Value, a Computed) as it is now, and gives anything else back.

local peek = ...
-- The builtins this chunk uses, read once: the plugin's globals are
-- writable, and a plugin that replaces `pairs` must not change how its
-- tree is read.
local pairs, ipairs, type, tostring, error, pcall = pairs, ipairs, type, tostring, error, pcall
local setmetatable = setmetatable
local insert, freeze = table.insert, table.freeze
-- Every node `helpers.node` made (weak keys): a node is one of these, so
-- a plugin cannot forge one. NODE is locked: getmetatable on a node gives
-- "UI node", not the table.
local made = setmetatable({}, { __mode = "k" })
local NODE = freeze({ __metatable = "UI node" })
local helpers = {}

local function isNode(v)
	return type(v) == "table" and made[v] == true
end

function helpers.node(kind, props)
	if props == nil then
		props = {}
	end
	if type(props) ~= "table" then
		error("h7/bad_argument: UI." .. kind .. " takes a table of props: UI." .. kind .. "({ ... })", 0)
	end
	local p = {}
	for k, v in pairs(props) do
		if k ~= "Children" and k ~= "Key" then
			p[k] = v
		end
	end
	local node = setmetatable({ t = kind, k = props.Key, p = p, c = props.Children }, NODE)
	made[node] = true
	return node
end

local EMPTY = { t = "Text", p = { Text = "" }, c = {} }

-- A List's Items as the wire has them ({ id, depth, heading, dim }), and
-- each item's Content as the List's children, in order.
local function listItems(use, items)
	local wire, kids = {}, {}
	if type(items) ~= "table" then
		return wire, kids
	end
	for _, item in ipairs(items) do
		if type(item) == "table" and item.Id ~= nil then
			insert(wire, { id = tostring(item.Id), depth = item.Depth, heading = item.Heading, dim = item.Dim })
			local content = use(item.Content)
			if type(content) == "string" then
				content = helpers.node("Text", { Text = content })
			end
			insert(kids, content)
		end
	end
	return wire, kids
end

-- A Table's Columns and Rows as the wire has them ({ key, title, ... }
-- and { id, cells, glyph, mark, depth, heading, dim }); a cell, glyph or
-- mark that is a node becomes { node = i }, child i of the Table.
local function tableParts(use, columns, rows)
	local cols, wire, kids = {}, {}, {}
	if type(columns) == "table" then
		for _, c in ipairs(columns) do
			if type(c) == "table" and c.Key ~= nil then
				insert(cols, {
					key = tostring(c.Key),
					title = c.Title,
					align = c.Align,
					min = c.Min,
					max = c.Max,
					flex = c.Flex,
					drop = c.Drop,
				})
			end
		end
	end
	local function cell(v)
		v = use(v)
		if type(v) == "string" or type(v) == "number" then
			return tostring(v)
		end
		if isNode(v) then
			insert(kids, v)
			return { node = #kids - 1 }
		end
		return nil
	end
	if type(rows) == "table" then
		for _, r in ipairs(rows) do
			if type(r) == "table" and r.Id ~= nil then
				local cells = {}
				if type(r.Cells) == "table" then
					for k, v in pairs(r.Cells) do
						cells[tostring(k)] = cell(v)
					end
				end
				insert(wire, {
					id = tostring(r.Id),
					cells = cells,
					glyph = cell(r.Glyph),
					mark = cell(r.Mark),
					depth = r.Depth,
					heading = r.Heading,
					dim = r.Dim,
				})
			end
		end
	end
	return cols, wire, kids
end

-- A Tree's Nodes as the wire has them: flat, in order, each with its
-- depth ({ id, depth }), each node's Content a child of the Tree in the
-- same order.
local function treeItems(use, nodes)
	local wire, kids = {}, {}
	local function walk(list, depth)
		list = use(list)
		if type(list) ~= "table" or depth > MAX_DEPTH then
			return
		end
		for _, item in ipairs(list) do
			if type(item) == "table" and item.Id ~= nil then
				insert(wire, { id = tostring(item.Id), depth = depth })
				local content = use(item.Content)
				if type(content) == "string" then
					content = helpers.node("Text", { Text = content })
				end
				insert(kids, content)
				walk(item.Children, depth + 1)
			end
		end
	end
	walk(nodes, 0)
	return wire, kids
end

-- A Tabs' tabs as the wire has them ({ id, title, badge }).
local function tabList(use, tabs)
	local wire = {}
	if type(tabs) == "table" then
		for _, tab in ipairs(tabs) do
			if type(tab) == "table" and tab.Id ~= nil then
				local title = use(tab.Title)
				local badge = use(tab.Badge)
				insert(wire, {
					id = tostring(tab.Id),
					title = if title == nil then "" else tostring(title),
					badge = if badge == nil then nil else tostring(badge),
				})
			end
		end
	end
	return wire
end

-- A Select's options as the wire has them ({ value, label }).
local function optionList(options)
	local wire = {}
	if type(options) == "table" then
		for _, o in ipairs(options) do
			if type(o) == "table" and o.Value ~= nil then
				local label = if o.Label == nil then o.Value else o.Label
				insert(wire, { value = tostring(o.Value), label = tostring(label) })
			end
		end
	end
	return wire
end

-- The props a component maps itself rather than sending as they are.
local MAPPED = {
	List = { Items = true },
	Table = { Columns = true, Rows = true },
	Tree = { Nodes = true },
	Tabs = { Tabs = true, Content = true },
	Form = { Fields = true },
	Select = { Options = true },
}

-- The tree drawn now. With `map`, each node's own table (its callbacks
-- and Values) is kept by its path on the wire ("0.2"), for its events.
local function resolve(use, value, depth, map, path)
	value = use(value)
	if not isNode(value) then
		return nil
	end
	if depth > MAX_DEPTH then
		error("h7/bad_argument: a view nests more than " .. MAX_DEPTH .. " deep", 0)
	end
	if type(value.p) ~= "table" or type(value.t) ~= "string" then
		error("h7/bad_argument: a UI node was changed after it was made: its t or p is gone", 0)
	end
	if map ~= nil then
		map[path] = value
	end
	local t = value.t
	-- A child of these stands for an item: one that draws nothing keeps
	-- its place.
	local items = t == "List" or t == "Table" or t == "Tree"
	local mapped = MAPPED[t]
	local p = {}
	for k, v in pairs(value.p) do
		if not (mapped and mapped[k]) then
			local got = use(v)
			if type(got) ~= "function" then
				p[k] = got
			end
		end
	end
	local kids
	if t == "List" then
		p.Items, kids = listItems(use, use(value.p.Items))
	elseif t == "Table" then
		p.Columns, p.Rows, kids = tableParts(use, use(value.p.Columns), use(value.p.Rows))
	elseif t == "Tree" then
		p.Items, kids = treeItems(use, value.p.Nodes)
	elseif t == "Tabs" then
		p.Tabs = tabList(use, use(value.p.Tabs))
		kids = { value.p.Content }
	elseif t == "Form" then
		-- Esc is the Form's only when it has an OnCancel.
		p.Cancel = if type(value.p.OnCancel) == "function" then true else nil
		kids = use(value.p.Fields)
	elseif t == "Select" then
		p.Options = optionList(use(value.p.Options))
		kids = use(value.c)
	else
		kids = use(value.c)
	end
	local c = {}
	if type(kids) == "table" then
		for i = 1, #kids do
			local at = nil
			if map ~= nil then
				at = if path == "" then tostring(#c) else path .. "." .. tostring(#c)
			end
			local r = resolve(use, kids[i], depth + 1, map, at)
			if r == nil and items then
				r = EMPTY
			end
			if r ~= nil then
				insert(c, r)
			end
		end
	end
	return { t = value.t, k = value.k, p = p, c = c }
end

-- Sets a two-way prop the client moved (a List's Selected, a field's
-- Value): only a Value the plugin can set. Whether it was set. A
-- read-only one (a Computed, a core proxy) refuses the Set: that is the
-- client's mistake (`act` answers h7/bad_argument), never an error of
-- the plugin's.
local function setValue(target, value)
	if target == nil then
		return false
	end
	local ok, set = pcall(function()
		return target.Set
	end)
	if not ok or type(set) ~= "function" then
		return false
	end
	return (pcall(set, target, value))
end

-- What an event on a node does: a collection's selection moved, an item
-- activated or a Tree node opened; a Tabs switched; a Form sent; a field
-- edited (a Toggle sends toggle); a Button pressed. Whether the node had
-- something to run for it.
local FIELDS = { TextField = true, NumberField = true, Toggle = true, Select = true }

local function nodeEvent(node, kind, value)
	local t, p = node.t, node.p
	if t == "List" or t == "Table" or t == "Tree" then
		if kind == "select" then
			return setValue(p.Selected, value)
		elseif kind == "activate" and type(p.OnActivate) == "function" then
			p.OnActivate(value)
			return true
		elseif kind == "toggle" and t == "Tree" and type(value) == "table" then
			return setValue(p.Open, value)
		end
	elseif t == "Tabs" then
		if kind == "select" then
			return setValue(p.Selected, value)
		end
	elseif t == "Form" then
		if kind == "submit" and type(p.OnSubmit) == "function" then
			p.OnSubmit()
			return true
		end
	elseif t == "Button" then
		if kind == "activate" and type(p.OnActivate) == "function" then
			p.OnActivate(value)
			return true
		end
	elseif FIELDS[t] and (kind == "change" or kind == "toggle") then
		return setValue(p.Value, value)
	end
	return false
end

-- Esc on a Form with an OnCancel (its key event, at its path): OnCancel
-- runs. Whether it did.
local function formCancel(node, kind, value)
	if node.t == "Form" and kind == "key" and value == "esc" and type(node.p.OnCancel) == "function" then
		node.p.OnCancel()
		return true
	end
	return false
end

-- The wire tree of what a surface's Render returned (nil when it is not
-- a node), and `map` filled with each node's own table by its path on
-- the wire ("" for the root, "0.2" for the root's first child's third),
-- for its events.
function helpers.tree(out, map)
	return resolve(peek, out, 0, map, "")
end

-- A client's event `kind` with `value` on the node at `path` of a drawn
-- surface (`map` from helpers.tree). Whether a handler ran.
function helpers.event(map, path, kind, value)
	local node = map[path]
	if node == nil then
		return false
	end
	if formCancel(node, kind, value) then
		return true
	end
	return nodeEvent(node, kind, value)
end

return helpers
