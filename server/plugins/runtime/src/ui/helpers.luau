-- The Luau half of plugin UI (ui/mod.rs, spec 9.6): the components as
-- nodes, the tree a mount's Render returned read as it is now, and what a
-- client's event on a node does. ui/tree.rs checks the resolved tree and
-- turns it into the mount's UiNodes. mod.rs replaces MAX_DEPTH with the
-- number before loading, and passes `peek`, which reads a live value (a
-- Value, a Computed) as it is now and gives anything else back, and
-- `writable`, which says whether a value is a Value a client may set.

local peek, writable = ...
-- The builtins this chunk uses, read once: the plugin's globals are
-- writable, and a plugin that replaces `pairs` must not change how its
-- tree is read.
local pairs, ipairs, type, tostring, error = pairs, ipairs, type, tostring, error
local setmetatable = setmetatable
local insert, freeze = table.insert, table.freeze
-- Every node `helpers.node` made (weak keys): a node is one of these, so
-- a plugin cannot forge one. NODE is locked: getmetatable on a node gives
-- "UI node", not the table.
local made = setmetatable({}, { __mode = "k" })
local NODE = freeze({ __metatable = "UI node" })
local helpers = {}

-- The props that hold a handler. tree.rs sees `true` for one that is set.
local HANDLERS = { OnPress = true, OnChange = true, OnActivate = true, OnSubmit = true }

local function isNode(v)
	return type(v) == "table" and made[v] == true
end

local function isFn(v)
	return type(v) == "function"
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

local function where(mount, t, path)
	local at = if path == "" then "the root" else "node " .. path
	return "h7/bad_argument: UI:Mount " .. mount .. ": UI." .. tostring(t) .. " at " .. at
end

-- The event kinds a node answers: a handler it has, or a two-way prop
-- holding a Value the client may set.
local function events(t, p)
	local ev = {}
	if t == "Button" then
		if isFn(p.OnPress) then
			insert(ev, "press")
		end
	elseif t == "List" or t == "Tree" then
		if isFn(p.OnActivate) then
			insert(ev, "press")
		end
		if writable(p.Selected) then
			insert(ev, "select")
		end
	elseif t == "Tabs" then
		if writable(p.Selected) then
			insert(ev, "select")
		end
	elseif t == "Toggle" then
		if writable(p.Value) or isFn(p.OnChange) then
			insert(ev, "toggle")
		end
	elseif t == "Select" then
		if writable(p.Value) or isFn(p.OnChange) then
			insert(ev, "select")
		end
	elseif t == "Input" then
		if writable(p.Value) then
			insert(ev, "change")
		end
		if isFn(p.OnSubmit) then
			insert(ev, "submit")
		end
	elseif t == "Form" then
		if isFn(p.OnSubmit) then
			insert(ev, "submit")
		end
	end
	return ev
end

-- The tree drawn now: { t, k, p, c, e, h } per node, with every live
-- prop read, a handler prop as `true`, `e` the node's event kinds and `h`
-- whether it was given Children. A node whose Visible is false is left
-- out, and so is a child that is not a node. Each node's own table (its
-- handlers and Values) is kept in `map` by its path ("0.2"), for events.
local function resolve(mount, value, depth, map, path)
	value = peek(value)
	if not isNode(value) then
		return nil
	end
	local t, raw = value.t, value.p
	if type(raw) ~= "table" or type(t) ~= "string" then
		error("h7/bad_argument: UI:Mount " .. mount .. ": a UI node was changed after it was made", 0)
	end
	if depth >= MAX_DEPTH then
		error(where(mount, t, path) .. ": a tree is at most " .. MAX_DEPTH .. " levels deep", 0)
	end
	if peek(raw.Visible) == false then
		return nil
	end
	map[path] = value
	local p = {}
	for k, v in pairs(raw) do
		if HANDLERS[k] then
			if not isFn(v) then
				error(where(mount, t, path) .. ": " .. tostring(k) .. " is a function, got " .. type(v), 0)
			end
			p[k] = true
		elseif k ~= "Visible" then
			p[k] = peek(v)
		end
	end
	local kids = peek(value.c)
	if kids ~= nil and type(kids) ~= "table" then
		error(where(mount, t, path) .. ": Children is a list of nodes, got " .. type(kids), 0)
	end
	local c = {}
	if kids ~= nil then
		for i = 1, #kids do
			local at = if path == "" then tostring(#c) else path .. "." .. tostring(#c)
			local r = resolve(mount, kids[i], depth + 1, map, at)
			if r ~= nil then
				insert(c, r)
			end
		end
	end
	return { t = t, k = peek(value.k), p = p, c = c, e = events(t, raw), h = kids ~= nil }
end

-- The resolved tree of what a mount's Render returned (nil when it is not
-- a node), and `map` filled for its events.
function helpers.tree(mount, out, map)
	return resolve(mount, out, 0, map, "")
end

-- Whether `id` is the Id of one of `items` (and, with `nested`, of their
-- Children, as a Tree has them).
local function hasId(items, id, nested, depth)
	items = peek(items)
	if type(items) ~= "table" or depth > MAX_DEPTH then
		return false
	end
	for _, item in ipairs(items) do
		if type(item) == "table" then
			if item.Id ~= nil and tostring(item.Id) == id then
				return true
			end
			if nested and hasId(item.Children, id, true, depth + 1) then
				return true
			end
		end
	end
	return false
end

-- Sets a two-way prop and runs the change handler: whichever the node
-- has. "unknown" when it has neither.
local function twoWay(target, onChange, v)
	local ran = false
	if writable(target) then
		target:Set(v)
		ran = true
	end
	if isFn(onChange) then
		onChange(v)
		ran = true
	end
	return if ran then "ran" else "unknown"
end

-- A client's event `kind` with `value` (always a string) on the node at
-- `path` of a drawn mount (`map` from helpers.tree): "ran" when a handler
-- ran or a Value was set, "unknown" when the node answers no such event,
-- "bad" when the value does not fit it (a toggle that is not true or
-- false, an id the node does not list).
function helpers.event(map, path, kind, value)
	local node = map[path]
	if node == nil then
		return "unknown"
	end
	local t, p = node.t, node.p
	if kind == "press" then
		if t == "Button" and isFn(p.OnPress) then
			p.OnPress()
			return "ran"
		end
		if (t == "List" or t == "Tree") and isFn(p.OnActivate) then
			if not hasId(p.Items, value, t == "Tree", 0) then
				return "bad"
			end
			p.OnActivate(value)
			return "ran"
		end
	elseif kind == "toggle" then
		if t == "Toggle" then
			if value ~= "true" and value ~= "false" then
				return "bad"
			end
			return twoWay(p.Value, p.OnChange, value == "true")
		end
	elseif kind == "select" then
		if t == "Select" then
			if not hasId(p.Items, value, false, 0) then
				return "bad"
			end
			return twoWay(p.Value, p.OnChange, value)
		end
		if t == "List" or t == "Tree" or t == "Tabs" then
			local items = if t == "Tabs" then p.Tabs else p.Items
			if not writable(p.Selected) then
				return "unknown"
			end
			if not hasId(items, value, t == "Tree", 0) then
				return "bad"
			end
			return twoWay(p.Selected, nil, value)
		end
	elseif kind == "change" then
		if t == "Input" then
			return twoWay(p.Value, nil, value)
		end
	elseif kind == "submit" then
		if t == "Input" and isFn(p.OnSubmit) then
			local text = peek(p.Value)
			p.OnSubmit(if type(text) == "string" then text else "")
			return "ran"
		end
		if t == "Form" and isFn(p.OnSubmit) then
			p.OnSubmit()
			return "ran"
		end
	end
	return "unknown"
end

return helpers
