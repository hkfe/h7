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
use h7_protocol::view::Node;
use mlua::{Function, Lua, LuaSerdeExt, Table, Value};

use super::Inner;

/// The components UI offers so far: those whose props go on the wire as
/// they are, renamed to snake_case. Lists, tables, trees, tabs and forms
/// map their props on the wire and come with the views' events.
const COMPONENTS: &[&str] = &[
    "Text", "Row", "Column", "Stack", "Box", "Spacer", "Badge", "KeyHint", "Time", "Spinner",
    "Progress", "Markdown", "Code", "Diff",
];

/// The named registry tables of a VM's commands and key actions.
const COMMANDS: &str = "h7.v2.commands";
const KEYS: &str = "h7.v2.keys";
/// The environment the plugin's files run in, and its loaded modules.
const ENV: &str = "h7.v2.env";
const MODULES: &str = "h7.v2.modules";

/// How deep a view tree may nest.
const MAX_DEPTH: usize = 64;

/// The Luau half: components as nodes, and a segment's live render.
const HELPERS: &str = r#"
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

local function resolve(use, value, depth)
	value = use(value)
	if type(value) ~= "table" or getmetatable(value) ~= NODE then
		return nil
	end
	if depth > MAX_DEPTH then
		error("h7/bad_argument: a view nests more than " .. MAX_DEPTH .. " deep", 0)
	end
	local p = {}
	for k, v in pairs(value.p) do
		local got = use(v)
		if type(got) ~= "function" then
			p[k] = got
		end
	end
	local c = {}
	local kids = use(value.c)
	if type(kids) == "table" then
		for _, kid in ipairs(kids) do
			local r = resolve(use, kid, depth + 1)
			if r ~= nil then
				table.insert(c, r)
			end
		end
	end
	return { t = value.t, k = value.k, p = p, c = c }
end

function helpers.segment(spec, win, publish)
	local render = spec.Render
	if type(render) ~= "function" then
		error("h7/bad_argument: a segment needs Render = function(scope, win) ... end", 0)
	end
	local scope = h7.Root:Inner()
	local out = render(scope, win)
	local live = scope:Computed(function(use)
		return resolve(use, out, 0)
	end)
	publish(live:Get())
	scope:Observer(live):OnChange(function()
		publish(live:Get())
	end)
	return function()
		scope:Destroy()
	end
end

return helpers
"#;

/// What a command or key gets, besides the plugin's own state.
pub struct Invocation {
    pub window: u64,
    pub args: String,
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
    let window = lua.create_table()?;
    window.raw_set("Id", inv.window)?;
    let invocation = lua.create_table()?;
    invocation.raw_set("Window", window)?;
    invocation.raw_set("Args", inv.args)?;
    run.call::<()>(invocation)?;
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
fn handle(lua: &Lua, remove: impl Fn(&Lua) -> mlua::Result<()> + 'static) -> mlua::Result<Table> {
    let handle = lua.create_table()?;
    handle.raw_set(
        "Remove",
        lua.create_function(move |lua, _this: Value| remove(lua))?,
    )?;
    Ok(handle)
}

fn upgrade(me: &Weak<Inner>) -> mlua::Result<Arc<Inner>> {
    me.upgrade()
        .ok_or_else(|| thrown(UNAVAILABLE, "the server is stopping"))
}

/// A spec table's field, with the record's name in the error.
fn field<T: mlua::FromLua>(spec: &Table, record: &str, key: &str) -> mlua::Result<T> {
    h7_api::glue::field(spec, record, key)
}

fn spec_table(spec: Value, call: &str, example: &str) -> mlua::Result<Table> {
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
    let segment: Function = helpers.get("segment")?;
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
        let publish = lua.create_function(move |lua, tree: Value| {
            let node = to_node(lua, &tree, 0)?;
            upgrade(&weak)?
                .publish(registered.clone(), node)
                .map_err(bad_argument)
        })?;
        let window = lua.create_table()?;
        window.raw_set("Id", 0)?;
        let destroy: Function = segment.call((spec, window, publish))?;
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
    Ok(ui)
}

fn make_input(lua: &Lua, grant: &Arc<Grant>, me: Weak<Inner>) -> mlua::Result<Table> {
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
    Ok(input)
}

/// A resolved view tree, `{t, k, p, c}`, as a protocol [`Node`]; `nil`
/// draws nothing. Props go on the wire in snake_case.
fn to_node(lua: &Lua, value: &Value, depth: usize) -> mlua::Result<Option<Node>> {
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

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
}
