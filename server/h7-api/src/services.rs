//! The hosts behind `h7:GetService`, by service name. h7-server builds one
//! registry and hands each plugin's VM a `GetService` for its own grant.

use std::collections::BTreeMap;
use std::sync::Arc;

use mlua::{Function, Lua, Table, Value};

use crate::error::{UNAVAILABLE, thrown};
use crate::grant::Grant;
use crate::{Host, registry};

/// What makes a hand-written service's table for one plugin.
pub type MakeTable = Arc<dyn Fn(&Lua, Arc<Grant>) -> mlua::Result<Table> + Send + Sync>;

/// Every service host this server has.
#[derive(Clone, Default)]
pub struct ServiceRegistry {
    hosts: BTreeMap<&'static str, Host>,
    /// Services whose host apigen does not generate yet (UI, Input):
    /// h7-server writes their tables by hand.
    by_hand: BTreeMap<&'static str, MakeTable>,
}

impl ServiceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a host; the one it replaces, if any.
    pub fn insert(&mut self, host: Host) -> Option<Host> {
        self.hosts.insert(host.name(), host)
    }

    /// Adds a hand-written service by name (`UI`): `make` builds its table
    /// for one plugin, after the same checks as a generated host's. A
    /// name the registry does not know is ignored.
    pub fn insert_with(
        &mut self,
        name: &str,
        make: impl Fn(&Lua, Arc<Grant>) -> mlua::Result<Table> + Send + Sync + 'static,
    ) {
        if let Some(service) = registry::service(name) {
            self.by_hand.insert(service.name, Arc::new(make));
        }
    }

    /// The host of a service, by name: `Tasks`.
    pub fn host(&self, name: &str) -> Option<&Host> {
        self.hosts.get(name)
    }

    /// The table `h7:GetService(name)` returns to the plugin `grant`
    /// belongs to: the service must be declared, in range and hosted.
    pub fn handle(&self, lua: &Lua, grant: &Arc<Grant>, name: &str) -> mlua::Result<Table> {
        let Some(service) = registry::service(name) else {
            return Err(grant.undeclared(name));
        };
        grant.check_service(service)?;
        if let Some(make) = self.by_hand.get(name) {
            return make(lua, Arc::clone(grant));
        }
        match self.hosts.get(name) {
            Some(host) => host.handle(lua, Arc::clone(grant)),
            None => Err(thrown(
                UNAVAILABLE,
                format!("{name} is not available in this build of H7"),
            )),
        }
    }

    /// `h7:GetService` for one plugin: call it with a colon. Each service's
    /// table is made once per VM, so two calls return the same table.
    pub fn get_service(self: &Arc<Self>, lua: &Lua, grant: Arc<Grant>) -> mlua::Result<Function> {
        let registry = Arc::clone(self);
        let made = lua.create_table()?;
        lua.create_function(move |lua, (h7, name): (Value, Value)| {
            // h7 is the host's table, not known here: any table passes.
            if !h7.is_table() {
                return Err(crate::glue::colon("h7", "GetService"));
            }
            let Value::String(name) = name else {
                return Err(crate::error::bad_argument(
                    "h7:GetService takes a service name: h7:GetService(\"Tasks\")",
                ));
            };
            let name = name.to_str()?.to_string();
            if let Some(table) = made.raw_get::<Option<Table>>(name.as_str())? {
                return Ok(table);
            }
            let table = registry.handle(lua, &grant, &name)?;
            made.raw_set(name, &table)?;
            Ok(table)
        })
    }
}
