//! Stand-ins for the runtime's `ReadValue` (M3.3) and `Signal` (M3.2),
//! as small as Settings and Storage need them. Replace them with the
//! runtime's when those land.
//!
//! - A read value asks the host each time it is read, so it is always
//!   current. In a v2 plugin's VM (the v2 runtime installed [`BRIDGE`]),
//!   it is a real Computed of the VM's reactive graph: `use(value)` in a
//!   Computed and Observers work, and the runtime's [`poll`] has it ask
//!   the host again, so what changed fires `Changed` (and redraws what
//!   uses it). Elsewhere (the hosts' own tests) it is a table whose `Get`
//!   asks the host.
//! - A signal keeps its handlers in the VM. The host queues what fired,
//!   and [`Signal::deliver`] runs the handlers after the entry that fired
//!   it, never inside it.

use std::cell::RefCell;
use std::rc::Rc;

use mlua::{Function, Lua, Table, Value};

/// The named registry value of a VM whose host values are reactive:
/// `{ make = function(get) -> ReadValue, poll = function() }`.
pub const BRIDGE: &str = "h7.v2.host_values";

/// The bridge's Luau half: one hidden tick value per VM. Each host value
/// is a Computed that reads the tick, then asks the host; a poll moves
/// the tick, so every host value asks again, and only those whose answer
/// changed (deep-equal for tables) fire `Changed`.
const BRIDGE_LUAU: &str = r#"
local root = h7.Root
local tick = root:Value(0)
local bridge = {}
function bridge.make(get)
	return root:Computed(function(use)
		use(tick)
		return get()
	end)
end
function bridge.poll()
	tick:Set(tick:Get() + 1)
end
return bridge
"#;

/// Makes the host values of this VM reactive (see the module doc). Call
/// it once, in an entry, before the plugin's code runs.
pub fn install_bridge(lua: &Lua) -> mlua::Result<()> {
    let bridge: Table = lua.load(BRIDGE_LUAU).set_name("=h7/values").eval()?;
    lua.set_named_registry_value(BRIDGE, bridge)
}

/// Asks every host value of this VM again (in an entry: what changed
/// fires when it ends). Nothing without the bridge.
pub fn poll(lua: &Lua) -> mlua::Result<()> {
    if let Some(bridge) = lua.named_registry_value::<Option<Table>>(BRIDGE)? {
        bridge.get::<Function>("poll")?.call::<()>(())?;
    }
    Ok(())
}

/// What read value `value` holds now (`value:Get()`): a table's or, in
/// a v2 VM, a Computed's.
pub fn get(value: &Value) -> mlua::Result<Value> {
    let get = match value {
        Value::Table(t) => t.get::<Function>("Get")?,
        Value::UserData(u) => mlua::ObjectLike::get::<Function>(u, "Get")?,
        _ => return Err(mlua::Error::runtime("not a read value")),
    };
    get.call(value.clone())
}

/// A read-only value whose reads call `get`.
pub fn read_value(lua: &Lua, get: Function) -> mlua::Result<Value> {
    if let Some(bridge) = lua.named_registry_value::<Option<Table>>(BRIDGE)? {
        return bridge.get::<Function>("make")?.call::<Value>(get);
    }
    let value = lua.create_table()?;
    let read = lua.create_function(move |_, _this: Value| get.call::<Value>(()))?;
    value.set("Get", read)?;
    value.set_readonly(true);
    Ok(Value::Table(value))
}

struct Handler {
    id: u64,
    once: bool,
    run: Function,
}

#[derive(Default)]
struct Handlers {
    next: u64,
    list: Vec<Handler>,
}

/// One signal of one VM: its handlers, and the table plugins see.
#[derive(Clone)]
pub struct Signal {
    handlers: Rc<RefCell<Handlers>>,
    table: Table,
}

impl Signal {
    /// A signal with `Connect` and `Once`. Each returns a connection with
    /// `Disconnect` and `Connected`.
    pub fn new(lua: &Lua) -> mlua::Result<Self> {
        let handlers = Rc::new(RefCell::new(Handlers::default()));
        let table = lua.create_table()?;
        for (name, once) in [("Connect", false), ("Once", true)] {
            let handlers = Rc::clone(&handlers);
            let f = lua.create_function(move |lua, (_this, run): (Value, Function)| {
                let id = {
                    let mut h = handlers.borrow_mut();
                    h.next += 1;
                    let id = h.next;
                    h.list.push(Handler { id, once, run });
                    id
                };
                connection(lua, Rc::clone(&handlers), id)
            })?;
            table.set(name, f)?;
        }
        table.set_readonly(true);
        Ok(Self { handlers, table })
    }

    pub fn table(&self) -> Table {
        self.table.clone()
    }

    /// Runs each handler with `args`. A handler that fails does not stop
    /// the others: its error is returned for the fault book.
    pub fn deliver(&self, args: impl mlua::IntoLuaMulti + Clone) -> Vec<mlua::Error> {
        let due: Vec<(u64, bool, Function)> = (self.handlers.borrow().list.iter())
            .map(|h| (h.id, h.once, h.run.clone()))
            .collect();
        let mut failed = Vec::new();
        for (id, once, run) in due {
            // A handler may disconnect a later one.
            if !self.handlers.borrow().list.iter().any(|h| h.id == id) {
                continue;
            }
            if once {
                self.handlers.borrow_mut().list.retain(|h| h.id != id);
            }
            if let Err(err) = run.call::<()>(args.clone()) {
                failed.push(err);
            }
        }
        failed
    }
}

fn connection(lua: &Lua, handlers: Rc<RefCell<Handlers>>, id: u64) -> mlua::Result<Table> {
    let connected = {
        let handlers = Rc::clone(&handlers);
        move || handlers.borrow().list.iter().any(|h| h.id == id)
    };
    let meta = lua.create_table()?;
    let read = connected.clone();
    meta.set(
        "__index",
        lua.create_function(move |_, (_this, key): (Value, String)| {
            Ok((key == "Connected").then(&read))
        })?,
    )?;
    let conn = lua.create_table()?;
    conn.set(
        "Disconnect",
        lua.create_function(move |_, _this: Value| {
            handlers.borrow_mut().list.retain(|h| h.id != id);
            Ok(())
        })?,
    )?;
    conn.set_metatable(Some(meta))?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_read_value_asks_each_time() {
        let lua = Lua::new();
        let n = Rc::new(RefCell::new(1));
        let get = {
            let n = Rc::clone(&n);
            lua.create_function(move |_, ()| Ok(*n.borrow())).unwrap()
        };
        lua.globals()
            .set("v", read_value(&lua, get).unwrap())
            .unwrap();
        assert_eq!(lua.load("return v:Get()").eval::<i64>().unwrap(), 1);
        *n.borrow_mut() = 7;
        assert_eq!(lua.load("return v:Get()").eval::<i64>().unwrap(), 7);
    }

    #[test]
    fn a_signal_runs_handlers_when_delivered_and_honours_once_and_disconnect() {
        let lua = Lua::new();
        let signal = Signal::new(&lua).unwrap();
        lua.globals().set("Changed", signal.table()).unwrap();
        lua.load(
            r#"
            seen = {}
            a = Changed:Connect(function(k) table.insert(seen, "a:" .. k) end)
            Changed:Once(function(k) table.insert(seen, "once:" .. k) end)
            Changed:Connect(function(k) error("boom") end)
            "#,
        )
        .exec()
        .unwrap();
        // Connecting runs nothing.
        assert_eq!(lua.load("return #seen").eval::<i64>().unwrap(), 0);
        assert_eq!(signal.deliver("x".to_string()).len(), 1);
        lua.load("assert(a.Connected); a:Disconnect(); assert(not a.Connected)")
            .exec()
            .unwrap();
        signal.deliver("y".to_string());
        let seen: Vec<String> = lua.load("return seen").eval().unwrap();
        assert_eq!(seen, ["a:x", "once:x"]);
    }
}
