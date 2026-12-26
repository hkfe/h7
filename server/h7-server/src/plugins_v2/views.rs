//! The UI and Input services for v2 plugins (apis/ui, apis/input), until
//! apigen generates their hosts: segments drawn by the surface manager,
//! the simple components, slash commands and key maps. Also how a plugin
//! loads: `src/init.luau` with a `require` for its other `src/` modules.
//!
//! A segment's render function runs once; what it returns is resolved
//! inside a Computed, so every live value it holds (a Computed text, a
//! live list of children) draws again when it changes.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Weak};

use h7_api::error::{UNAVAILABLE, bad_argument, thrown};
use h7_api::glue::colon;
use h7_api::rt::{Entry, Fault, VmHandle};
use h7_api::{Grant, ServiceRegistry};
use h7_protocol::view::{Node, Surface};
use mlua::{Function, Lua, LuaSerdeExt, Table, Value};

use super::Inner;

/// The components UI offers: every one in apis/ui/View.d.luau. Most
/// props go on the wire as they are, renamed to snake_case; the
/// collections, Form and Select map theirs (`resolve` in [`HELPERS`]), and
/// a float runs their events.
const COMPONENTS: &[&str] = &[
    "Text",
    "Row",
    "Column",
    "Stack",
    "Box",
    "Spacer",
    "Badge",
    "KeyHint",
    "Time",
    "Spinner",
    "Progress",
    "Markdown",
    "Code",
    "Diff",
    "List",
    "Table",
    "Tree",
    "Tabs",
    "Form",
    "TextField",
    "NumberField",
    "Toggle",
    "Select",
];

/// The named registry table of a VM's open floats: each one's event
/// handler, by `<float id>#<window>`.
const FLOATS: &str = "h7.v2.floats";

/// The named registry table of the UI helpers, for the jobs the runtime
/// posts (a decoration's row).
pub(super) const HELPERS_KEY: &str = "h7.v2.ui_helpers";

/// The named registry tables of a VM's commands and key actions.
const COMMANDS: &str = "h7.v2.commands";
const KEYS: &str = "h7.v2.keys";
/// The action name `Input:Idle`'s Run is kept under in [`KEYS`]: no
/// `[keys]` action can be called that (a manifest's actions are checked).
pub(super) const IDLE: &str = "<idle>";
/// The environment the plugin's files run in, and its loaded modules.
const ENV: &str = "h7.v2.env";
const MODULES: &str = "h7.v2.modules";
/// The Session of the command or key running now, while its `Run` runs:
/// what `Exec:Run` and `Exec:Has` default to (apis: the invoking
/// thread's folder).
pub(super) const INVOKING: &str = "h7.v2.invoking";

/// How deep a view tree may nest.
const MAX_DEPTH: usize = 64;

/// The Luau half: components as nodes, and a segment's live render.
const HELPERS: &str = r##"
local NODE = {}
local helpers = {}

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
	return setmetatable({ t = kind, k = props.Key, p = p, c = props.Children }, NODE)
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
			table.insert(wire, { id = tostring(item.Id), depth = item.Depth, heading = item.Heading, dim = item.Dim })
			local content = use(item.Content)
			if type(content) == "string" then
				content = helpers.node("Text", { Text = content })
			end
			table.insert(kids, content)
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
				table.insert(cols, {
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
		if type(v) == "table" and getmetatable(v) == NODE then
			table.insert(kids, v)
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
				table.insert(wire, {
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
				table.insert(wire, { id = tostring(item.Id), depth = depth })
				local content = use(item.Content)
				if type(content) == "string" then
					content = helpers.node("Text", { Text = content })
				end
				table.insert(kids, content)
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
				table.insert(wire, {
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
				table.insert(wire, { value = tostring(o.Value), label = tostring(label) })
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
	if type(value) ~= "table" or getmetatable(value) ~= NODE then
		return nil
	end
	if depth > MAX_DEPTH then
		error("h7/bad_argument: a view nests more than " .. MAX_DEPTH .. " deep", 0)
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
				table.insert(c, r)
			end
		end
	end
	return { t = value.t, k = value.k, p = p, c = c }
end

-- Sets a two-way prop the client moved (a List's Selected, a field's
-- Value): only a Value the plugin can set.
local function setValue(target, value)
	if target == nil then
		return
	end
	local ok, set = pcall(function()
		return target.Set
	end)
	if ok and type(set) == "function" then
		target:Set(value)
	end
end

-- What an event on a node of a float does: a collection's selection
-- moved, an item activated or a Tree node opened; a Tabs switched; a
-- Form sent; a field edited (a Toggle sends toggle).
local FIELDS = { TextField = true, NumberField = true, Toggle = true, Select = true }

local function nodeEvent(node, kind, value)
	local t, p = node.t, node.p
	if t == "List" or t == "Table" or t == "Tree" then
		if kind == "select" then
			setValue(p.Selected, value)
		elseif kind == "activate" and type(p.OnActivate) == "function" then
			p.OnActivate(value)
		elseif kind == "toggle" and t == "Tree" and type(value) == "table" then
			setValue(p.Open, value)
		end
	elseif t == "Tabs" then
		if kind == "select" then
			setValue(p.Selected, value)
		end
	elseif t == "Form" then
		if kind == "submit" and type(p.OnSubmit) == "function" then
			p.OnSubmit()
		end
	elseif FIELDS[t] and (kind == "change" or kind == "toggle") then
		setValue(p.Value, value)
	end
end

-- Esc on a Form with an OnCancel (its key event, at its path): OnCancel
-- runs. A Form that is the whole float still closes with it.
local function formCancel(node, kind, value)
	if node ~= nil and node.t == "Form" and kind == "key" and value == "esc" and type(node.p.OnCancel) == "function" then
		node.p.OnCancel()
	end
end

helpers.floats = {}

-- UI:Float: host.show(window id, tree, chrome) draws it in a window, and
-- is false when the window cannot (it has no floats and got a toast, or
-- it is gone); host.close(window id) takes it away, host.fire(win) fires
-- Closed.
function helpers.float(spec, host)
	local render = spec.Render
	if type(render) ~= "function" then
		error("h7/bad_argument: a float needs Render = function(scope, win, props) ... end", 0)
	end
	local open = {}
	local shown = {}
	local function isOpen(id)
		local v = shown[id]
		if v == nil then
			v = h7.Root:Value(false)
			shown[id] = v
		end
		return v
	end
	local function shut(id, told)
		local st = open[id]
		if st == nil then
			return
		end
		open[id] = nil
		helpers.floats[spec.Id .. "#" .. tostring(id)] = nil
		st.scope:Destroy()
		if not told then
			host.close(id)
		end
		isOpen(id):Set(false)
		host.fire(st.win)
	end
	local function openIn(win, props)
		local id = win.Id
		shut(id, false)
		local scope = h7.Root:Inner()
		local st = { scope = scope, win = win, map = {} }
		local key = spec.Id .. "#" .. tostring(id)
		open[id] = st
		local shown = true
		local ok, err = pcall(function()
			local out = render(scope, win, props)
			local live = scope:Computed(function(use)
				local map = {}
				local tree = resolve(use, out, 0, map, "")
				st.map = map
				return {
					tree = tree,
					chrome = { Title = use(spec.Title), Right = use(spec.Right), Footer = use(spec.Footer) },
				}
			end)
			helpers.floats[key] = function(path, kind, value)
				formCancel(st.map[path], kind, value)
				if kind == "key" and path == "" then
					if value == "esc" then
						return shut(id, true)
					end
					-- A screen saver: any other key closes it too, and goes
					-- nowhere else (UI:Screen's AnyKeyCloses).
					if spec.AnyKeyCloses == true then
						return shut(id, false)
					end
					local k = if type(spec.Keys) == "table" then spec.Keys[value] else nil
					if type(k) == "table" and type(k.Run) == "function" then
						k.Run(win)
						return
					end
					-- Not this surface's: the runtime tries the plugin's
					-- own binding of the key.
					return false
				end
				local node = st.map[path]
				if node == nil then
					return
				end
				nodeEvent(node, kind, value)
			end
			-- A later draw the window cannot take is dropped: a window that
			-- went tells the float it closed.
			local function draw()
				local now = live:Get()
				return host.show(id, now.tree, now.chrome)
			end
			shown = draw() ~= false
			if shown then
				scope:Observer(live):OnChange(draw)
			end
		end)
		if not ok or not shown then
			-- A first render or draw that fails, or a window that cannot
			-- draw it, leaves nothing open: Toggle opens it next time, and
			-- IsOpen stays false.
			if open[id] == st then
				open[id] = nil
			end
			helpers.floats[key] = nil
			scope:Destroy()
			pcall(host.close, id)
			if not ok then
				error(err, 0)
			end
			return
		end
		isOpen(id):Set(true)
	end
	local float = {}
	local function check(self, name)
		if self ~= float then
			error("h7/bad_argument: call float:" .. name .. " with a colon", 0)
		end
	end
	function float.Open(self, win, props)
		check(self, "Open")
		openIn(win, props)
	end
	function float.Close(self, win)
		check(self, "Close")
		shut(win.Id, false)
	end
	function float.Toggle(self, win, props)
		check(self, "Toggle")
		if open[win.Id] ~= nil then
			shut(win.Id, false)
		else
			openIn(win, props)
		end
	end
	function float.IsOpen(self, win)
		check(self, "IsOpen")
		return isOpen(win.Id)
	end
	function float.Remove(self)
		check(self, "Remove")
		for id in pairs(open) do
			shut(id, false)
		end
	end
	float.Closed = host.closed
	return float
end

-- UI:Segment: one scope per window, rendered with that window's handle.
-- sync(ids) follows the windows open now; publish(id, tree) draws it in
-- window id, and publish(id, nil) takes it away there.
helpers.segments = {}

function helpers.segment(spec, ids, handleOf, publish)
	local render = spec.Render
	if type(render) ~= "function" then
		error("h7/bad_argument: a segment needs Render = function(scope, win) ... end", 0)
	end
	local inst = {}
	local function open(id)
		local scope = h7.Root:Inner()
		inst[id] = scope
		local out = render(scope, handleOf(id))
		local live = scope:Computed(function(use)
			return resolve(use, out, 0)
		end)
		publish(id, live:Get())
		scope:Observer(live):OnChange(function()
			publish(id, live:Get())
		end)
	end
	local function close(id)
		local scope = inst[id]
		if scope ~= nil then
			inst[id] = nil
			scope:Destroy()
			publish(id, nil)
		end
	end
	local entry = {}
	function entry.sync(now)
		local want, first = {}, nil
		for _, id in ipairs(now) do
			want[id] = true
			if inst[id] == nil then
				local ok, err = pcall(open, id)
				if not ok and first == nil then
					first = err
				end
			end
		end
		local gone = {}
		for id in pairs(inst) do
			if not want[id] then
				table.insert(gone, id)
			end
		end
		for _, id in ipairs(gone) do
			close(id)
		end
		if first ~= nil then
			error(first, 0)
		end
	end
	entry.sync(ids)
	helpers.segments[spec.Id] = entry
	return function()
		if helpers.segments[spec.Id] == entry then
			helpers.segments[spec.Id] = nil
		end
		local all = {}
		for id in pairs(inst) do
			table.insert(all, id)
		end
		for _, id in ipairs(all) do
			close(id)
		end
	end
end

-- The windows open now changed: each segment follows them.
function helpers.windows(ids)
	local first = nil
	for _, entry in pairs(helpers.segments) do
		local ok, err = pcall(entry.sync, ids)
		if not ok and first == nil then
			first = err
		end
	end
	if first ~= nil then
		error(first, 0)
	end
end

-- UI:Decorate: one scope per (window, thread, row), made the first time a
-- window shows the row, until the window leaves the thread (decoForget);
-- publish(key, tree) keeps what it draws there.
helpers.decorations = {}

function helpers.decorate(spec, publish)
	if type(spec.Render) ~= "function" then
		error("h7/bad_argument: a decoration needs Render = function(scope, row, win) ... end", 0)
	end
	local d = { spec = spec, publish = publish, inst = {} }
	helpers.decorations[spec.Id] = d
	return function()
		if helpers.decorations[spec.Id] == d then
			helpers.decorations[spec.Id] = nil
		end
		for _, scope in pairs(d.inst) do
			scope:Destroy()
		end
		d.inst = {}
	end
end

function helpers.decoRender(id, key, row, win)
	local d = helpers.decorations[id]
	if d == nil or d.inst[key] ~= nil then
		return
	end
	local scope = h7.Root:Inner()
	d.inst[key] = scope
	local out = d.spec.Render(scope, row, win)
	local live = scope:Computed(function(use)
		return resolve(use, out, 0)
	end)
	d.publish(key, live:Get())
	scope:Observer(live):OnChange(function()
		d.publish(key, live:Get())
	end)
end

-- Window `window` left the rows it showed (another thread, or it closed):
-- their scopes, and what the plugin keeps in them, go.
function helpers.decoForget(id, window)
	local d = helpers.decorations[id]
	if d == nil then
		return
	end
	local prefix, gone = window .. "|", {}
	for key in pairs(d.inst) do
		if string.sub(key, 1, #prefix) == prefix then
			table.insert(gone, key)
		end
	end
	for _, key in ipairs(gone) do
		local scope = d.inst[key]
		d.inst[key] = nil
		scope:Destroy()
	end
end

function helpers.decoActivate(id, row, win)
	local d = helpers.decorations[id]
	if d ~= nil and type(d.spec.OnActivate) == "function" then
		d.spec.OnActivate(row, win)
	end
end

-- UI:InsertRow: one scope per window, made the first time a window shows
-- the row; publish(window, tree) keeps what it draws there. `key` names
-- the row in the VM (its id and thread).
helpers.rows = {}

function helpers.insertRow(key, spec, publish)
	if type(spec.Render) ~= "function" then
		error("h7/bad_argument: a custom row needs Render = function(scope, win) ... end", 0)
	end
	local r = { spec = spec, publish = publish, inst = {} }
	local old = helpers.rows[key]
	helpers.rows[key] = r
	if old ~= nil then
		for _, scope in pairs(old.inst) do
			scope:Destroy()
		end
	end
	return function()
		if helpers.rows[key] == r then
			helpers.rows[key] = nil
		end
		for _, scope in pairs(r.inst) do
			scope:Destroy()
		end
		r.inst = {}
	end
end

function helpers.rowRender(key, window, win)
	local r = helpers.rows[key]
	if r == nil or r.inst[window] ~= nil then
		return
	end
	local scope = h7.Root:Inner()
	r.inst[window] = scope
	local out = r.spec.Render(scope, win)
	local live = scope:Computed(function(use)
		return resolve(use, out, 0)
	end)
	r.publish(window, live:Get())
	scope:Observer(live):OnChange(function()
		r.publish(window, live:Get())
	end)
end

return helpers
"##;

/// What a command or key gets, besides the plugin's own state.
pub struct Invocation {
    pub window: u64,
    pub args: String,
    /// The hub thread the window shows.
    pub session: Option<String>,
    /// The hosts and the plugin's grant, for its `Window` and `Session`
    /// handles; without them the window is `{ Id = window }`.
    pub wired: Option<(super::wired::Core, Grant)>,
}

/// One of a plugin's bindings, as `Input.Bindings` gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginBinding {
    pub action: String,
    pub keys: Vec<String>,
    pub mode: &'static str,
    pub desc: String,
    pub source: &'static str,
    /// The other actions that wanted one of its keys in its mode, and
    /// `h7` for a key H7 keeps.
    pub conflicts: Vec<String>,
}

/// A segment as registered.
#[derive(Debug, Clone)]
pub struct SegmentSpec {
    pub plugin: String,
    pub id: String,
    pub bar: String,
    pub order: f64,
}

/// Adds UI and Input to `registry`, each plugin's table tied to the
/// runtime `me`.
pub fn install(registry: &mut ServiceRegistry, me: &Weak<Inner>) {
    let ui = me.clone();
    registry.insert_with("UI", move |lua, grant| make_ui(lua, &grant, ui.clone()));
    let input = me.clone();
    registry.insert_with("Input", move |lua, grant| {
        make_input(lua, &grant, input.clone())
    });
}

/// Loads the plugin: `src/init.luau` in an environment with `require`.
pub fn load(vm: &VmHandle, src: &Path) -> Receiver<Result<(), Fault>> {
    let src = src.to_path_buf();
    vm.run_as(Entry::Load, "load", move |lua| {
        crate::services::value::install_bridge(lua)?;
        let env = lua.create_table()?;
        let meta = lua.create_table()?;
        meta.raw_set("__index", lua.globals())?;
        env.set_metatable(Some(meta))?;
        env.raw_set("require", require_fn(lua, src.clone())?)?;
        lua.set_named_registry_value(ENV, &env)?;
        lua.set_named_registry_value(MODULES, lua.create_table()?)?;
        let code = read(&src.join("init.luau"))?;
        lua.load(code)
            .set_name("@src/init.luau")
            .set_mode(mlua::chunk::ChunkMode::Text)
            .set_environment(env)
            .exec()
    })
}

/// A source file, without a leading BOM.
fn read(path: &Path) -> mlua::Result<String> {
    let code = fs::read_to_string(path)
        .map_err(|e| mlua::Error::runtime(format!("cannot read {}: {e}", path.display())))?;
    Ok(code.strip_prefix('\u{feff}').unwrap_or(&code).to_string())
}

/// `require("./name")`: `src/name.luau`, once (spec 13.1: one level, no
/// subfolders).
fn require_fn(lua: &Lua, src: PathBuf) -> mlua::Result<Function> {
    lua.create_function(move |lua, request: String| {
        let name = request
            .strip_prefix("./")
            .filter(|n| {
                !n.is_empty()
                    && n.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
            .ok_or_else(|| {
                bad_argument(format!(
                    "require({request:?}): a module is \"./name\", the file src/name.luau"
                ))
            })?;
        let modules: Table = lua.named_registry_value(MODULES)?;
        match modules.raw_get::<Value>(name)? {
            Value::Boolean(false) => {
                return Err(mlua::Error::runtime(format!(
                    "require({request:?}): the modules require each other in a cycle"
                )));
            }
            Value::Nil => {}
            loaded => return Ok(loaded),
        }
        modules.raw_set(name, false)?;
        let code = read(&src.join(format!("{name}.luau")))?;
        let env: Table = lua.named_registry_value(ENV)?;
        let value: Value = lua
            .load(code)
            .set_name(format!("@src/{name}.luau"))
            .set_mode(mlua::chunk::ChunkMode::Text)
            .set_environment(env)
            .call(())?;
        // A module that returns nothing is loaded all the same.
        let kept = if value.is_nil() {
            Value::Boolean(true)
        } else {
            value
        };
        modules.raw_set(name, kept.clone())?;
        Ok(kept)
    })
}

/// Runs command `name`'s `Run`: whether the plugin registered it.
pub fn run_command(vm: &VmHandle, name: &str, inv: Invocation) -> Receiver<Result<bool, Fault>> {
    let name = name.to_string();
    vm.run_as(Entry::Key, &format!("command:/{name}"), move |lua| {
        call(lua, COMMANDS, &name, inv)
    })
}

/// Runs key action `action`'s `Run`: whether the plugin mapped it.
pub fn run_key(vm: &VmHandle, action: &str, inv: Invocation) -> Receiver<Result<bool, Fault>> {
    let action = action.to_string();
    vm.run_as(Entry::Key, &format!("key:{action}"), move |lua| {
        call(lua, KEYS, &action, inv)
    })
}

fn call(lua: &Lua, table: &str, key: &str, inv: Invocation) -> mlua::Result<bool> {
    let Some(registered) = lua.named_registry_value::<Option<Table>>(table)? else {
        return Ok(false);
    };
    let Some(run) = registered.raw_get::<Option<Function>>(key)? else {
        return Ok(false);
    };
    let invocation = lua.create_table()?;
    match &inv.wired {
        Some((core, grant)) => {
            let window = super::wired::window_handle(core, lua, grant, inv.window)?;
            invocation.raw_set("Window", window)?;
            if let Some(id) = &inv.session {
                // The thread as the window already heard it: the hub sends
                // a record to the windows before Sessions reads it, and the
                // plugin's values ask the host again only at its next pump,
                // so a command sent at once (a chat id the turn just
                // learned) would find the record before.
                core.sessions.refresh();
                crate::services::value::poll(lua)?;
                let session = super::wired::session_handle(core, lua, grant, id)?;
                invocation.raw_set("Session", session)?;
            }
        }
        None => {
            let window = lua.create_table()?;
            window.raw_set("Id", inv.window)?;
            invocation.raw_set("Window", window)?;
        }
    }
    invocation.raw_set("Args", inv.args)?;
    lua.set_named_registry_value(INVOKING, invocation.raw_get::<Value>("Session")?)?;
    // Only a key or command the user pressed may read the clipboard: not
    // the idle action, which runs while nobody does anything
    // (Clipboard.d.luau).
    if key != IDLE {
        lua.set_named_registry_value(super::reach::INVOKED_WINDOW, inv.window)?;
    }
    let ran = run.call::<()>(invocation);
    lua.unset_named_registry_value(INVOKING)?;
    lua.unset_named_registry_value(super::reach::INVOKED_WINDOW)?;
    ran?;
    Ok(true)
}

/// The VM's named registry table `name`, made on first use.
fn registered(lua: &Lua, name: &str) -> mlua::Result<Table> {
    if let Some(table) = lua.named_registry_value::<Option<Table>>(name)? {
        return Ok(table);
    }
    let table = lua.create_table()?;
    lua.set_named_registry_value(name, &table)?;
    Ok(table)
}

/// A `Handle` whose `Remove` runs `remove`.
pub(super) fn handle(
    lua: &Lua,
    remove: impl Fn(&Lua) -> mlua::Result<()> + 'static,
) -> mlua::Result<Table> {
    let handle = lua.create_table()?;
    handle.raw_set(
        "Remove",
        lua.create_function(move |lua, _this: Value| remove(lua))?,
    )?;
    Ok(handle)
}

pub(super) fn upgrade(me: &Weak<Inner>) -> mlua::Result<Arc<Inner>> {
    me.upgrade()
        .ok_or_else(|| thrown(UNAVAILABLE, "the server is stopping"))
}

/// A spec table's field, with the record's name in the error.
pub(super) fn field<T: mlua::FromLua>(spec: &Table, record: &str, key: &str) -> mlua::Result<T> {
    h7_api::glue::field(spec, record, key)
}

pub(super) fn spec_table(spec: Value, call: &str, example: &str) -> mlua::Result<Table> {
    match spec {
        Value::Table(t) => Ok(t),
        _ => Err(bad_argument(format!(
            "{call} takes a table: {call}({example})"
        ))),
    }
}

fn make_ui(lua: &Lua, grant: &Arc<Grant>, me: Weak<Inner>) -> mlua::Result<Table> {
    let helpers: Table = lua
        .load(HELPERS.replace("MAX_DEPTH", &MAX_DEPTH.to_string()))
        .set_name("=h7/ui")
        .eval()?;
    lua.set_named_registry_value(HELPERS_KEY, &helpers)?;
    let ui = lua.create_table()?;
    let node: Function = helpers.get("node")?;
    for &kind in COMPONENTS {
        let node = node.clone();
        ui.raw_set(
            kind,
            lua.create_function(move |_, props: Value| node.call::<Value>((kind, props)))?,
        )?;
    }
    let plugin = grant.plugin().to_string();
    let me_float = me.clone();
    let segment: Function = helpers.get("segment")?;
    let grant_s = Arc::clone(grant);
    let add = lua.create_function(move |lua, (this, spec): (Value, Value)| {
        if !this.is_table() {
            return Err(colon("UI", "Segment"));
        }
        let spec = spec_table(
            spec,
            "UI:Segment",
            "{ Id = \"x\", Bar = \"status\", Render = ... }",
        )?;
        let id: String = field(&spec, "SegmentSpec", "Id")?;
        let bar: String = field(&spec, "SegmentSpec", "Bar")?;
        let order: Option<f64> = field(&spec, "SegmentSpec", "Order")?;
        if !crate::surfaces::BARS.contains(&bar.as_str()) {
            return Err(bad_argument(format!(
                "Bar {bar:?} is one of {}",
                crate::surfaces::BARS.join(", ")
            )));
        }
        let runtime = upgrade(&me)?;
        runtime.lasting(&plugin, "UI:Segment", Some(&bar))?;
        let registered = SegmentSpec {
            plugin: plugin.clone(),
            id: id.clone(),
            bar,
            order: order.unwrap_or(0.0),
        };
        let weak = me.clone();
        let publish = lua.create_function(move |lua, (window, tree): (u64, Value)| {
            let node = to_node(lua, &tree, 0)?;
            upgrade(&weak)?
                .publish(registered.clone(), window, node)
                .map_err(bad_argument)
        })?;
        let (core, g) = (runtime.core.clone(), Arc::clone(&grant_s));
        let handle_of = lua
            .create_function(move |lua, id: u64| super::wired::window_handle(&core, lua, &g, id))?;
        let destroy: Function = segment.call((spec, runtime.window_ids(), handle_of, publish))?;
        let (weak, plugin) = (me.clone(), plugin.clone());
        handle(lua, move |_| {
            destroy.call::<()>(())?;
            if let Some(runtime) = weak.upgrade() {
                runtime.remove_segment(&plugin, &id);
            }
            Ok(())
        })
    })?;
    ui.raw_set("Segment", add)?;
    ui.raw_set(
        "Decorate",
        super::rows::decorate_fn(lua, grant, &me_float, helpers.get("decorate")?)?,
    )?;
    ui.raw_set(
        "InsertRow",
        super::rows::insert_row_fn(lua, grant, &me_float, helpers.get("insertRow")?)?,
    )?;
    ui.raw_set("Notice", super::rows::notice_fn(lua, &me_float)?)?;
    ui.raw_set(
        "Split",
        split_fn(lua, grant, &me_float, helpers.get("float")?)?,
    )?;
    let floats: Table = helpers.get("floats")?;
    lua.set_named_registry_value(FLOATS, floats)?;
    let float: Function = helpers.get("float")?;
    let plugin = grant.plugin().to_string();
    let me_toast = me_float.clone();
    let me_words = me_float.clone();
    ui.raw_set("Float", openable(lua, &me_float, &plugin, &float, false)?)?;
    ui.raw_set("Screen", openable(lua, &me_float, &plugin, &float, true)?)?;
    let words_owner = plugin.clone();
    let words = lua.create_function(
        move |_, (this, words, opts): (Value, Vec<String>, Option<Table>)| {
            if !this.is_table() {
                return Err(colon("UI", "SetWorkingWords"));
            }
            let every_ms: Option<f64> = match &opts {
                Some(o) => field(o, "WorkingWordsOptions", "EveryMs")?,
                None => None,
            };
            let anim: Option<String> = match &opts {
                Some(o) => field(o, "WorkingWordsOptions", "Anim")?,
                None => None,
            };
            let every_ms = every_ms.filter(|ms| *ms > 0.0).map(|ms| ms as u64);
            let runtime = upgrade(&me_words)?;
            // Spec 7.3: lasting, so not while a lazy plugin loads.
            runtime.lasting(&words_owner, "UI:SetWorkingWords", None)?;
            runtime.set_words(&words_owner, words, every_ms, anim);
            Ok(())
        },
    )?;
    ui.raw_set("SetWorkingWords", words)?;
    let toast = lua.create_function(
        move |lua, (this, target, text, level): (Value, Value, String, Option<String>)| {
            if !this.is_table() {
                return Err(colon("UI", "Toast"));
            }
            let level = match level.as_deref() {
                None | Some("info") => h7_protocol::Level::Info,
                Some("warn") => h7_protocol::Level::Warn,
                Some("error") => h7_protocol::Level::Error,
                Some(other) => {
                    return Err(bad_argument(format!(
                        "UI:Toast's level is \"info\", \"warn\" or \"error\", not {other:?}"
                    )));
                }
            };
            let hub = (upgrade(&me_toast)?.hub.upgrade())
                .ok_or_else(|| thrown(UNAVAILABLE, "the server is stopping"))?;
            let session = crate::services::sessions::SessionsService::id_of(lua, &target);
            let window = match (&target, &session) {
                (Value::Nil, _) | (_, Some(_)) => None,
                (Value::Table(t), None) => Some(t.raw_get::<u64>("Id").map_err(|_| {
                    bad_argument("UI:Toast's target is a Window, a Session or nil")
                })?),
                _ => {
                    return Err(bad_argument(
                        "UI:Toast's target is a Window, a Session or nil",
                    ));
                }
            };
            super::ports::toast(&hub, window, session.as_deref(), text, level);
            Ok(())
        },
    )?;
    ui.raw_set("Toast", toast)?;
    Ok(ui)
}

/// `UI:Float` or (`screen`) `UI:Screen`: an openable drawn in each
/// window it is opened in, its events run by the float helper.
fn openable(
    lua: &Lua,
    me: &Weak<Inner>,
    plugin: &str,
    float: &Function,
    screen: bool,
) -> mlua::Result<Function> {
    let (me, plugin, float) = (me.clone(), plugin.to_string(), float.clone());
    let (name, spec_name) = if screen {
        ("UI:Screen", "ScreenSpec")
    } else {
        ("UI:Float", "FloatSpec")
    };
    lua.create_function(move |lua, (this, spec): (Value, Value)| {
        if !this.is_table() {
            return Err(colon("UI", if screen { "Screen" } else { "Float" }));
        }
        let spec = spec_table(spec, name, "{ Id = \"x\", Render = ... }")?;
        let id: String = field(&spec, spec_name, "Id")?;
        if id.is_empty() || id.len() > 64 || id.contains(['/', '#']) {
            return Err(bad_argument(format!(
                "{spec_name}.Id {id:?} cannot name a view"
            )));
        }
        let (anchor, width, height, focus) = if screen {
            (None, None, None, None)
        } else {
            let anchor: Option<String> = field(&spec, spec_name, "Anchor")?;
            let width: Option<u32> = field(&spec, spec_name, "Width")?;
            let height: Option<u32> = field(&spec, spec_name, "Height")?;
            let focus: Option<bool> = field(&spec, spec_name, "Focus")?;
            (anchor, width, height, focus)
        };
        if screen {
            let _: Option<bool> = field(&spec, spec_name, "AnyKeyCloses")?;
        }
        let keys = surface_keys(&spec)?;
        let closed = h7_api::rt::Signal::new(lua)?;
        let host = lua.create_table()?;
        let (weak, owner, fid) = (me.clone(), plugin.clone(), id.clone());
        host.raw_set(
            "show",
            lua.create_function(move |lua, (window, tree, chrome): (u64, Value, Table)| {
                let Some(node) = to_node(lua, &tree, 0)? else {
                    return Ok(true);
                };
                let surface = if screen {
                    Surface::Screen {
                        title: chrome.get("Title")?,
                        keys: keys.clone(),
                    }
                } else {
                    Surface::Float {
                        anchor: anchor.clone(),
                        width,
                        height,
                        title: chrome.get("Title")?,
                        right: chrome.get("Right")?,
                        footer: chrome.get("Footer")?,
                        focus: focus.unwrap_or(true),
                        keys: keys.clone(),
                    }
                };
                upgrade(&weak)?
                    .float_show(&owner, &fid, window, surface, node)
                    .map_err(|why| thrown(UNAVAILABLE, why))
            })?,
        )?;
        let (weak, owner, fid) = (me.clone(), plugin.clone(), id.clone());
        host.raw_set(
            "close",
            lua.create_function(move |_, window: u64| {
                if let Some(runtime) = weak.upgrade() {
                    runtime.float_close(&owner, &fid, window);
                }
                Ok(())
            })?,
        )?;
        let fired = closed.clone();
        host.raw_set(
            "fire",
            lua.create_function(move |lua, win: Value| fired.fire(lua, win))?,
        )?;
        host.raw_set("closed", closed)?;
        float.call::<Table>((spec, host))
    })
}

/// The keys a float's or screen's `Keys` handle, sorted, for the client
/// to send to the plugin before any node takes them: each entry with a
/// `Run`, but never Esc, which always closes the surface.
fn surface_keys(spec: &Table) -> mlua::Result<Vec<String>> {
    let Value::Table(keys) = spec.raw_get::<Value>("Keys")? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for pair in keys.pairs::<Value, Value>() {
        let (name, entry) = pair?;
        let runs = match &entry {
            Value::Table(t) => t.raw_get::<Value>("Run")?.is_function(),
            _ => false,
        };
        if let (Value::String(name), true) = (name, runs) {
            let name = name.to_str()?.to_string();
            if name != "esc" {
                out.push(name);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Runs a float's event in its VM: `key` is `<float id>#<window>`.
/// False for a key with no node (`path` empty) that the surface had no
/// use for: not Esc, no `AnyKeyCloses`, no entry in its `Keys`.
pub fn float_event(
    vm: &VmHandle,
    key: String,
    path: &[u32],
    kind: &str,
    value: Option<serde_json::Value>,
) -> Receiver<Result<bool, Fault>> {
    let path = (path.iter().map(ToString::to_string))
        .collect::<Vec<_>>()
        .join(".");
    let kind = kind.to_string();
    let entry = match kind.as_str() {
        "key" => Entry::Key,
        _ => Entry::Event,
    };
    vm.run_as(entry, &format!("float:{key}"), move |lua| {
        let Some(floats) = lua.named_registry_value::<Option<Table>>(FLOATS)? else {
            return Ok(true);
        };
        let Some(handler) = floats.raw_get::<Option<Function>>(key.as_str())? else {
            return Ok(true);
        };
        let value = match value {
            Some(v) => lua.to_value(&v)?,
            None => Value::Nil,
        };
        Ok(handler.call::<Option<bool>>((path, kind, value))? != Some(false))
    })
}

fn make_input(lua: &Lua, grant: &Arc<Grant>, me: Weak<Inner>) -> mlua::Result<Table> {
    let keys_rt = me.clone();
    let keys = me.clone();
    let input = lua.create_table()?;
    let plugin = grant.plugin().to_string();
    let (owner, runtime) = (plugin.clone(), me.clone());
    let command = lua.create_function(move |lua, (this, spec): (Value, Value)| {
        if !this.is_table() {
            return Err(colon("Input", "Command"));
        }
        let spec = spec_table(spec, "Input:Command", "{ Name = \"x\", Description = \"...\", Run = ... }")?;
        let name: String = field(&spec, "CommandSpec", "Name")?;
        let run: Function = field(&spec, "CommandSpec", "Run")?;
        if !upgrade(&runtime)?.declares(&owner, Some(&name), None) {
            return Err(thrown(
                "h7/lazy_undeclared",
                format!("{owner} adds /{name}, which plugin.toml does not declare: add [commands.{name}]"),
            ));
        }
        registered(lua, COMMANDS)?.raw_set(name.as_str(), run)?;
        handle(lua, move |lua| registered(lua, COMMANDS)?.raw_set(name.as_str(), Value::Nil))
    })?;
    input.raw_set("Command", command)?;
    let map = lua.create_function(move |lua, (this, spec): (Value, Value)| {
        if !this.is_table() {
            return Err(colon("Input", "Map"));
        }
        let spec = spec_table(spec, "Input:Map", "{ Action = \"x\", Keys = \"ctrl+x\", Desc = \"...\", Run = ... }")?;
        let action: String = field(&spec, "MapSpec", "Action")?;
        let run: Function = field(&spec, "MapSpec", "Run")?;
        if !upgrade(&me)?.declares(&plugin, None, Some(&action)) {
            return Err(thrown(
                "h7/lazy_undeclared",
                format!("{plugin} maps {action}, which plugin.toml does not declare: add [keys.{action}]"),
            ));
        }
        registered(lua, KEYS)?.raw_set(action.as_str(), run)?;
        handle(lua, move |lua| registered(lua, KEYS)?.raw_set(action.as_str(), Value::Nil))
    })?;
    input.raw_set("Map", map)?;
    let (idle_owner, idle_rt) = (grant.plugin().to_string(), keys.clone());
    let idle = lua.create_function(move |lua, (this, spec): (Value, Value)| {
        if !this.is_table() {
            return Err(colon("Input", "Idle"));
        }
        let spec = spec_table(spec, "Input:Idle", "{ AfterMs = 300000, Run = ... }")?;
        let after_ms: f64 = field(&spec, "IdleSpec", "AfterMs")?;
        let run: Function = field(&spec, "IdleSpec", "Run")?;
        if !after_ms.is_finite() || after_ms < 0.0 {
            return Err(bad_argument("IdleSpec.AfterMs is 0 or more"));
        }
        let runtime = upgrade(&idle_rt)?;
        // Spec 7.3: lasting, so not while a lazy plugin loads.
        runtime.lasting(&idle_owner, "Input:Idle", None)?;
        // One idle action a plugin: a second call replaces the first.
        registered(lua, KEYS)?.raw_set(IDLE, run)?;
        runtime.set_idle(&idle_owner, Some(after_ms as u64));
        let (owner, rt) = (idle_owner.clone(), idle_rt.clone());
        handle(lua, move |lua| {
            if let Some(rt) = rt.upgrade() {
                rt.set_idle(&owner, None);
            }
            registered(lua, KEYS)?.raw_set(IDLE, Value::Nil)
        })
    })?;
    input.raw_set("Idle", idle)?;
    input.raw_set(
        "KeysFor",
        lua.create_function(
            move |lua, (this, action, _win): (Value, String, Option<Value>)| {
                if !this.is_table() {
                    return Err(colon("Input", "KeysFor"));
                }
                // No folder narrows keys yet, so every window sees the same.
                let me = keys.clone();
                let get = lua.create_function(move |lua, ()| {
                    let found = me.upgrade().map(|rt| rt.keys_for(&action));
                    lua.create_sequence_from(found.unwrap_or_default())
                })?;
                crate::services::value::read_value(lua, get)
            },
        )?,
    )?;
    let (owner, rt) = (grant.plugin().to_string(), keys_rt.clone());
    input.raw_set(
        "BindingsIn",
        lua.create_function(move |lua, (this, win): (Value, Value)| {
            if !this.is_table() {
                return Err(colon("Input", "BindingsIn"));
            }
            if !win.is_table() {
                return Err(bad_argument("Input:BindingsIn takes a Window"));
            }
            // No folder narrows keys yet, so a window sees Input.Bindings.
            bindings_value(lua, &rt, &owner)
        })?,
    )?;
    // Leader and Bindings are made on first read, then kept; any other
    // member is not in this H7.
    let (owner, rt) = (grant.plugin().to_string(), keys_rt);
    let meta = lua.create_table()?;
    meta.raw_set(
        "__index",
        lua.create_function(move |lua, (this, key): (Table, Value)| {
            let name = match &key {
                Value::String(s) => s.to_string_lossy(),
                _ => String::new(),
            };
            let value = match name.as_str() {
                "Leader" => {
                    let rt = rt.clone();
                    let get = lua.create_function(move |_, ()| {
                        Ok(rt.upgrade().map(|rt| rt.leader()).unwrap_or_default())
                    })?;
                    crate::services::value::read_value(lua, get)?
                }
                "Bindings" => bindings_value(lua, &rt, &owner)?,
                _ => {
                    return Err(thrown(
                        UNAVAILABLE,
                        format!("Input has no member {name:?} in this H7"),
                    ));
                }
            };
            this.raw_set(key, value.clone())?;
            Ok(value)
        })?,
    )?;
    input.set_metatable(Some(meta))?;
    Ok(input)
}

/// A read value of `plugin`'s bindings (`Input.Bindings`), each a
/// `Binding` table.
pub(super) fn bindings_value(lua: &Lua, rt: &Weak<Inner>, plugin: &str) -> mlua::Result<Value> {
    let (rt, plugin) = (rt.clone(), plugin.to_string());
    let get = lua.create_function(move |lua, ()| {
        let list = rt.upgrade().map(|rt| rt.bindings_of(&plugin));
        let out = lua.create_table()?;
        for b in list.unwrap_or_default() {
            let t = lua.create_table()?;
            t.raw_set("Action", b.action)?;
            t.raw_set("Keys", lua.create_sequence_from(b.keys)?)?;
            t.raw_set("Mode", b.mode)?;
            t.raw_set("Desc", b.desc)?;
            t.raw_set("Source", b.source)?;
            t.raw_set("Conflicts", lua.create_sequence_from(b.conflicts)?)?;
            out.raw_push(t)?;
        }
        Ok(out)
    })?;
    crate::services::value::read_value(lua, get)
}

/// A resolved view tree, `{t, k, p, c}`, as a protocol [`Node`]; `nil`
/// draws nothing. Props go on the wire in snake_case.
pub(super) fn to_node(lua: &Lua, value: &Value, depth: usize) -> mlua::Result<Option<Node>> {
    let Value::Table(table) = value else {
        return Ok(None);
    };
    if depth > MAX_DEPTH {
        return Err(bad_argument(format!(
            "a view nests more than {MAX_DEPTH} deep"
        )));
    }
    let mut node = Node::new(table.raw_get::<String>("t")?);
    node.k = table.raw_get("k")?;
    if let Some(props) = table.raw_get::<Option<Table>>("p")? {
        for pair in props.pairs::<String, Value>() {
            let (key, value) = pair?;
            if matches!(
                value,
                Value::Function(_)
                    | Value::UserData(_)
                    | Value::Thread(_)
                    | Value::LightUserData(_)
            ) {
                continue;
            }
            node.p.insert(snake_case(&key), lua.from_value(value)?);
        }
    }
    if let Some(children) = table.raw_get::<Option<Table>>("c")? {
        for child in children.sequence_values::<Value>() {
            if let Some(child) = to_node(lua, &child?, depth + 1)? {
                node.c.push(child);
            }
        }
    }
    Ok(Some(node))
}

/// `BorderColor` as the wire names it: `border_color`.
fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// `UI:Split`: an openable beside the chat in each window it is opened
/// in, its events run by the float helper. Below `MinColumns` the window
/// shows it as a float instead (the client does).
fn split_fn(
    lua: &Lua,
    grant: &Arc<Grant>,
    me: &Weak<Inner>,
    float: Function,
) -> mlua::Result<Function> {
    let (me, plugin) = (me.clone(), grant.plugin().to_string());
    lua.create_function(move |lua, (this, spec): (Value, Value)| {
        if !this.is_table() {
            return Err(colon("UI", "Split"));
        }
        let spec = spec_table(
            spec,
            "UI:Split",
            "{ Id = \"x\", Side = \"right\", Size = 40, Render = ... }",
        )?;
        let id: String = field(&spec, "SplitSpec", "Id")?;
        if id.is_empty() || id.len() > 64 || id.contains(['/', '#']) {
            return Err(bad_argument(format!(
                "SplitSpec.Id {id:?} cannot name a view"
            )));
        }
        let side: String = field(&spec, "SplitSpec", "Side")?;
        if !["left", "right", "bottom"].contains(&side.as_str()) {
            return Err(bad_argument(format!(
                "SplitSpec.Side is \"left\", \"right\" or \"bottom\", not {side:?}"
            )));
        }
        let size: f64 = field(&spec, "SplitSpec", "Size")?;
        if !size.is_finite() || size <= 0.0 {
            return Err(bad_argument(format!(
                "SplitSpec.Size is a number of columns, or a fraction below 1, not {size}"
            )));
        }
        let min_columns: Option<u32> = field(&spec, "SplitSpec", "MinColumns")?;
        let closed = h7_api::rt::Signal::new(lua)?;
        let host = lua.create_table()?;
        let (weak, owner, sid) = (me.clone(), plugin.clone(), id.clone());
        host.raw_set(
            "show",
            lua.create_function(move |lua, (window, tree, chrome): (u64, Value, Table)| {
                let Some(node) = to_node(lua, &tree, 0)? else {
                    return Ok(true);
                };
                let surface = Surface::Split {
                    side: side.clone(),
                    size: Some(size),
                    min_columns,
                    title: chrome.get("Title")?,
                };
                upgrade(&weak)?
                    .float_show(&owner, &sid, window, surface, node)
                    .map_err(|why| thrown(UNAVAILABLE, why))
            })?,
        )?;
        let (weak, owner, sid) = (me.clone(), plugin.clone(), id.clone());
        host.raw_set(
            "close",
            lua.create_function(move |_, window: u64| {
                if let Some(runtime) = weak.upgrade() {
                    runtime.float_close(&owner, &sid, window);
                }
                Ok(())
            })?,
        )?;
        let fired = closed.clone();
        host.raw_set(
            "fire",
            lua.create_function(move |lua, win: Value| fired.fire(lua, win))?,
        )?;
        host.raw_set("closed", closed)?;
        float.call::<Table>((spec, host))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// Loads `src/init.luau` (and `src/m.luau` when given) in a fresh VM.
    fn load_files(init: &str, module: Option<&str>) -> Result<(), Fault> {
        use h7_api::rt::{Pool, VmConfig};

        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("init.luau"), init).unwrap();
        if let Some(module) = module {
            fs::write(src.join("m.luau"), module).unwrap();
        }
        let pool = Pool::new(1);
        let vm = pool.spawn("p", VmConfig::default()).unwrap();
        load(&vm, &src)
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap()
    }

    /// A plugin file that starts like Luau bytecode is refused, in
    /// `init.luau` and in a required module: Luau does not verify
    /// bytecode, so it must never reach `luau_load` as a binary chunk.
    #[test]
    fn a_source_file_that_looks_like_bytecode_never_loads_as_bytecode() {
        for fake in [
            "\u{0}message from a fake chunk",
            "\u{6}\u{3}message from a fake chunk",
        ] {
            for (init, module) in [(fake, None), ("require(\"./m\")", Some(fake))] {
                match load_files(init, module) {
                    Err(Fault::Error(text)) => {
                        assert!(text.contains("binary chunk"), "{fake:?}: {text}");
                        assert!(
                            !text.contains("message from a fake chunk"),
                            "{fake:?}: {text}"
                        );
                    }
                    other => panic!("{fake:?}: expected an error, got {other:?}"),
                }
            }
        }
        // Plain source text still loads, through require too.
        load_files(
            "local m = require(\"./m\") assert(m == 1)",
            Some("return 1"),
        )
        .unwrap();
    }

    #[test]
    fn a_float_whose_first_draw_fails_is_left_closed() {
        use h7_api::rt::{Vm, VmConfig};

        let mut vm = Vm::new("p", VmConfig::default()).unwrap();
        vm.run(Entry::Load, |lua| {
            let helpers: Table = lua
                .load(HELPERS.replace("MAX_DEPTH", &MAX_DEPTH.to_string()))
                .eval()?;
            lua.globals().set("helpers", helpers)?;
            lua.load(
                r#"
                shows, closes = 0, 0
                fail = true
                local host = {
                    show = function()
                        shows += 1
                        if fail then error("h7/unavailable: no window") end
                        return true
                    end,
                    close = function() closes += 1 end,
                    fire = function() end,
                    closed = nil,
                }
                local f = helpers.float({ Id = "f", Render = function() return helpers.node("Text", { Text = "hi" }) end }, host)
                local win = { Id = 1 }
                assert(not pcall(f.Open, f, win))
                assert(f:IsOpen(win):Get() == false)
                assert(next(helpers.floats) == nil, "no handler is left")
                fail = false
                f:Toggle(win)
                assert(shows == 2, "Toggle opened it again")
                assert(f:IsOpen(win):Get() == true)
                "#,
            )
            .exec()
        })
        .unwrap();
    }

    #[test]
    fn a_float_a_window_cannot_draw_is_left_closed_and_a_window_gone_closes_it() {
        use h7_api::rt::{Vm, VmConfig};

        let mut vm = Vm::new("p", VmConfig::default()).unwrap();
        vm.run(Entry::Load, |lua| {
            let helpers: Table = lua
                .load(HELPERS.replace("MAX_DEPTH", &MAX_DEPTH.to_string()))
                .eval()?;
            lua.globals().set("helpers", helpers)?;
            lua.load(
                r#"
                n = { shows = 0, closes = 0, fired = 0 }
                drawable = false
                local host = {
                    show = function()
                        n.shows += 1
                        return drawable
                    end,
                    close = function() n.closes += 1 end,
                    fire = function() n.fired += 1 end,
                    closed = nil,
                }
                text = h7.Root:Value("a")
                f = helpers.float({ Id = "f", Render = function()
                    return helpers.node("Text", { Text = text })
                end }, host)
                win = { Id = 1 }
                -- No floats in this window: no error, nothing open, no Closed.
                f:Open(win)
                assert(n.shows == 1)
                assert(f:IsOpen(win):Get() == false)
                assert(next(helpers.floats) == nil, "no handler is left")
                assert(n.fired == 0)
                -- Open in a window that draws it; the window goes, and a
                -- draw it misses is dropped without an error.
                drawable = true
                f:Open(win)
                assert(f:IsOpen(win):Get() == true)
                drawable = false
                text:Set("b")
                "#,
            )
            .exec()
        })
        .unwrap();
        // The change is drawn by the observer: the draw the window misses
        // faults nothing.
        let faults = vm.deliver();
        assert!(faults.is_empty(), "{faults:?}");
        vm.run(Entry::Event, |lua| {
            lua.load(
                r#"
                -- Through a local: Luau reads a global path such as
                -- n.fired once, as the chunk loads.
                local n = n
                assert(n.shows == 3, "the change was drawn: " .. n.shows)
                -- The window going tells it esc: shut, without a close.
                local before = n.closes
                helpers.floats["f#1"]("", "key", "esc")
                assert(f:IsOpen(win):Get() == false, "esc shut it")
                assert(n.fired == 1, "Closed fired: " .. n.fired)
                assert(n.closes == before, "a window gone is not told to close")
                "#,
            )
            .exec()
        })
        .unwrap();
    }

    // A key no node took comes with no path (the TUI sends it for floats
    // and screens): a screen saver closes on any key, another surface runs
    // its Keys entry, and a key it has none for is left to the runtime
    // (false), which tries the plugin's own binding of it.
    // parity: P-SAVER-01, P-USAGE-02
    #[test]
    fn a_key_no_node_took_closes_a_saver_or_runs_the_surfaces_keys() {
        use h7_api::rt::{Vm, VmConfig};

        let mut vm = Vm::new("p", VmConfig::default()).unwrap();
        vm.run(Entry::Load, |lua| {
            let helpers: Table = lua
                .load(HELPERS.replace("MAX_DEPTH", &MAX_DEPTH.to_string()))
                .eval()?;
            lua.globals().set("helpers", helpers)?;
            lua.load(
                r#"
                local n = { closes = 0, fired = 0, reads = 0 }
                local function host()
                    return {
                        show = function() return true end,
                        close = function() n.closes += 1 end,
                        fire = function() n.fired += 1 end,
                        closed = nil,
                    }
                end
                local text = function() return helpers.node("Text", { Text = "zz" }) end
                local win = { Id = 1 }
                local saver = helpers.float({ Id = "saver", AnyKeyCloses = true, Render = text }, host())
                saver:Open(win)
                helpers.floats["saver#1"]("", "key", "q")
                assert(saver:IsOpen(win):Get() == false, "any key closed the saver")
                assert(n.closes == 1 and n.fired == 1, "closed and told: " .. n.closes .. " " .. n.fired)
                local usage = helpers.float({
                    Id = "usage",
                    Render = text,
                    Keys = { r = { Run = function(w)
                        assert(w == win, "Run gets the window")
                        n.reads += 1
                    end } },
                }, host())
                usage:Open(win)
                helpers.floats["usage#1"]("", "key", "r")
                assert(n.reads == 1, "r ran the screen's Keys.r")
                local left = helpers.floats["usage#1"]("", "key", "x")
                assert(left == false, "a key it has no entry for is left to the runtime")
                assert(usage:IsOpen(win):Get() == true, "and leaves it open")
                assert(n.closes == 1)
                "#,
            )
            .exec()
        })
        .unwrap();
    }

    // The mount names the keys the plugin handles, so the client sends
    // them before a node takes them: each Keys entry with a Run, sorted,
    // and never Esc.
    #[test]
    fn a_surfaces_keys_are_its_keys_entries_with_a_run_but_esc() {
        let lua = Lua::new();
        let spec: Table = lua
            .load(
                r#"{ Keys = {
                    r = { Run = function() end },
                    enter = { Desc = "open", Run = function() end },
                    esc = { Run = function() end },
                    tab = { Desc = "no Run" },
                    [1] = { Run = function() end },
                } }"#,
            )
            .eval()
            .unwrap();
        assert_eq!(surface_keys(&spec).unwrap(), ["enter", "r"]);
        let none: Table = lua.load("{ Keys = 3 }").eval().unwrap();
        assert!(surface_keys(&none).unwrap().is_empty());
        let empty = lua.create_table().unwrap();
        assert!(surface_keys(&empty).unwrap().is_empty());
    }

    #[test]
    fn trees_tabs_forms_and_fields_go_on_the_wire_and_take_their_events() {
        use h7_api::rt::{Vm, VmConfig};

        let mut vm = Vm::new("p", VmConfig::default()).unwrap();
        let wire = vm
            .run(Entry::Load, |lua| {
                let helpers: Table = lua
                    .load(HELPERS.replace("MAX_DEPTH", &MAX_DEPTH.to_string()))
                    .eval()?;
                lua.globals().set("helpers", helpers)?;
                lua.load(
                    r#"
                    local N = helpers.node
                    local host = {
                        show = function(_, tree) drawn = tree return true end,
                        close = function() end,
                        fire = function() end,
                        closed = nil,
                    }
                    open = h7.Root:Value({})
                    sel = h7.Root:Value(nil)
                    tab = h7.Root:Value("a")
                    on = h7.Root:Value(false)
                    n = h7.Root:Value(1)
                    pick = h7.Root:Value("x")
                    said = {}
                    f = helpers.float({ Id = "f", Render = function()
                        return N("Column", { Children = {
                            N("Tree", {
                                Nodes = { { Id = "r", Content = N("Text", { Text = "root" }),
                                    Children = { { Id = "c", Content = "child" } } } },
                                Open = open, Selected = sel,
                                OnActivate = function(id) table.insert(said, "activate " .. id) end,
                            }),
                            N("Tabs", {
                                Tabs = { { Id = "a", Title = "A" }, { Id = "b", Title = "B", Badge = "2" } },
                                Selected = tab, Content = N("Text", { Text = "body" }),
                            }),
                            N("Form", {
                                SubmitLabel = "Save",
                                OnSubmit = function() table.insert(said, "submit") end,
                                OnCancel = function() table.insert(said, "cancel") end,
                                Fields = {
                                    N("Toggle", { Label = "On", Value = on }),
                                    N("NumberField", { Label = "N", Value = n, Min = 0 }),
                                    N("Select", { Label = "P", Value = pick,
                                        Options = { { Value = "x", Label = "Ex" }, { Value = "y", Label = "Why" } } }),
                                },
                            }),
                        } })
                    end }, host)
                    f:Open({ Id = 1 })
                    "#,
                )
                .exec()?;
                let drawn: Value = lua.globals().get("drawn")?;
                let node = to_node(lua, &drawn, 0)?.unwrap();
                Ok(serde_json::to_value(node).unwrap())
            })
            .unwrap();
        let tree = &wire["c"][0];
        assert_eq!(tree["t"], "Tree", "{wire}");
        let items: Vec<(String, f64)> = (tree["p"]["items"].as_array().unwrap().iter())
            .map(|i| {
                (
                    i["id"].as_str().unwrap().to_string(),
                    i["depth"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(items, [("r".to_string(), 0.0), ("c".to_string(), 1.0)]);
        assert_eq!(tree["c"][0]["p"]["text"], "root");
        assert_eq!(tree["c"][1]["p"]["text"], "child");
        let tabs = &wire["c"][1];
        assert_eq!(
            tabs["p"]["tabs"],
            serde_json::json!([{"id":"a","title":"A"},{"id":"b","title":"B","badge":"2"}])
        );
        assert_eq!(tabs["p"]["selected"], "a");
        assert_eq!(tabs["c"][0]["p"]["text"], "body");
        let form = &wire["c"][2];
        assert_eq!(form["p"]["submit_label"], "Save");
        assert_eq!(form["p"]["cancel"], true);
        assert!(form["p"].get("fields").is_none(), "{form}");
        assert_eq!(form["c"][0]["t"], "Toggle");
        assert_eq!(form["c"][0]["p"]["value"], false);
        assert_eq!(form["c"][1]["p"]["value"].as_f64(), Some(1.0));
        assert_eq!(
            form["c"][2]["p"]["options"],
            serde_json::json!([{"value":"x","label":"Ex"},{"value":"y","label":"Why"}])
        );
        vm.run(Entry::Event, |lua| {
            lua.load(
                r#"
                local on_ = helpers.floats["f#1"]
                on_("0", "toggle", { r = true })
                assert(open:Get().r == true, "Tree toggle sets Open")
                on_("0", "select", "c")
                assert(sel:Get() == "c", "Tree select sets Selected")
                on_("0", "activate", "c")
                on_("1", "select", "b")
                assert(tab:Get() == "b", "Tabs select sets Selected")
                on_("2.0", "toggle", true)
                assert(on:Get() == true, "a Toggle's toggle sets Value")
                on_("2.1", "change", 7)
                assert(n:Get() == 7, "a NumberField's change sets Value")
                on_("2.2", "change", "y")
                assert(pick:Get() == "y", "a Select's change sets Value")
                on_("2", "submit")
                on_("2", "key", "esc")
                assert(table.concat(said, ",") == "activate c,submit,cancel", table.concat(said, ","))
                assert(f:IsOpen({ Id = 1 }):Get() == true, "esc on a Form inside stays open")
                "#,
            )
            .exec()
        })
        .unwrap();
    }

    #[test]
    fn props_go_on_the_wire_in_snake_case() {
        assert_eq!(snake_case("Text"), "text");
        assert_eq!(snake_case("BorderColor"), "border_color");
        assert_eq!(snake_case("gap"), "gap");
    }

    #[test]
    fn a_resolved_tree_becomes_a_node_without_functions() {
        let lua = Lua::new();
        let tree: Value = lua
            .load(
                r#"return { t = "Row", p = { Gap = 1, OnClick = function() end },
                   c = { { t = "Text", k = "a", p = { Text = "hi", Bold = true }, c = {} } } }"#,
            )
            .eval()
            .unwrap();
        let node = to_node(&lua, &tree, 0).unwrap().unwrap();
        assert_eq!(node.t, "Row");
        assert!(node.p.contains_key("gap") && !node.p.contains_key("on_click"));
        assert_eq!(node.c[0].k.as_deref(), Some("a"));
        assert_eq!(node.c[0].p["text"], "hi");
        assert_eq!(node.c[0].p["bold"], true);
        assert!(to_node(&lua, &Value::Nil, 0).unwrap().is_none());
    }

    /// The innermost text of an error a call raised: a callback's cause.
    fn raised(err: &mlua::Error) -> String {
        match err {
            mlua::Error::CallbackError { cause, .. } => raised(cause),
            mlua::Error::RuntimeError(text) => text.clone(),
            other => other.to_string(),
        }
    }

    /// qa/fixtures/ui-refusals.json on the real UI table: each case is
    /// refused with its message, or taken (with no server behind it, a
    /// taken call may say the server is stopping). h7-lua's
    /// tests/harness_ui.rs runs the same cases on the H7Test mock.
    #[test]
    fn the_ui_refuses_what_the_shared_cases_list() {
        use h7_api::rt::{Vm, VmConfig};

        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../../../qa/fixtures/ui-refusals.json")).unwrap();
        let mut vm = Vm::new("probe", VmConfig::default()).unwrap();
        let wrong = vm
            .run(Entry::Load, |lua| {
                let ui = make_ui(lua, &Arc::new(Grant::new("probe")), Weak::new())?;
                lua.globals().set("UI", ui)?;
                let session = lua.create_table()?;
                session.raw_set("Id", "s1")?;
                lua.globals().set("S", session)?;
                let mut wrong = Vec::new();
                for case in cases["cases"].as_array().unwrap() {
                    let name = case["name"].as_str().unwrap();
                    let code = case["code"].as_str().unwrap();
                    let got = lua
                        .load(code)
                        .set_name(name)
                        .exec()
                        .err()
                        .map(|e| raised(&e));
                    let ok = match (case["error"].as_str(), &got) {
                        (Some(want), Some(got)) => got == want,
                        (None, None) => true,
                        (None, Some(got)) => {
                            got.starts_with("h7/unavailable: the server is stopping")
                        }
                        (Some(_), None) => false,
                    };
                    if !ok {
                        wrong.push(format!("{name}: {got:?}"));
                    }
                }
                Ok(wrong)
            })
            .unwrap();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn only_a_key_or_command_may_read_the_clipboard_not_the_idle_action() {
        use h7_api::rt::{Vm, VmConfig};

        let mut vm = Vm::new("p", VmConfig::default()).unwrap();
        let seen = vm
            .run(Entry::Load, |lua| {
                let probe = lua.create_function(|lua, ()| {
                    lua.named_registry_value::<Option<u64>>(
                        crate::plugins_v2::reach::INVOKED_WINDOW,
                    )
                })?;
                lua.globals().set("invoked", probe)?;
                let run: Function = lua
                    .load("return function() seen = invoked() or 0 end")
                    .eval()?;
                registered(lua, KEYS)?.raw_set(IDLE, run.clone())?;
                registered(lua, KEYS)?.raw_set("paste", run)?;
                let inv = |window| Invocation {
                    window,
                    args: String::new(),
                    session: None,
                    wired: None,
                };
                assert!(call(lua, KEYS, "paste", inv(3))?);
                let key: u64 = lua.globals().get("seen")?;
                assert!(call(lua, KEYS, IDLE, inv(4))?);
                let idle: u64 = lua.globals().get("seen")?;
                let after: Option<u64> =
                    lua.named_registry_value(crate::plugins_v2::reach::INVOKED_WINDOW)?;
                Ok((key, idle, after))
            })
            .unwrap();
        assert_eq!(seen, (3, 0, None));
    }
}
