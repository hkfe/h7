//! The generated service hosts wired to v2 plugins so far: Log and Tasks.
//! apigen writes their tables (h7-api's `Host`); the server's hosts in
//! [`crate::services`] still implement the stand-in traits of
//! `services::api`, so each is wrapped here until that file goes.
//!
//! Neither needs the user's consent: Log writes the plugin's own log and
//! shows its declared problems, Tasks runs its timers. The hosts that do
//! (Notify, Sessions, ...) are in [`super::wired`], and a plugin's grant
//! holds them only once the install consent record does
//! ([`super::consent`]).

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use h7_api::glue::JsonObject;
use h7_api::{Grant, Host, ServiceRegistry};
use h7_lua::{Ui, UiPiece, next_ui_id};
use h7_manifest::ErrorDoc;
use h7_protocol::Level;
use mlua::{Function, Lua, Value};

use super::Inner;
use crate::services::api::{self, LogHost as _, TasksHost as _};
use crate::services::log::{Errors, LogService, Notices};
use crate::services::tasks::TasksService;
use crate::services::{Clock, SystemClock};

/// The services wired here. None needs consent (see the module doc).
#[cfg(test)]
const WIRED: &[&str] = &["Log", "Tasks"];

/// The hosts the runtime keeps a hold of: Log, to show a fault once;
/// Tasks, to run what is due.
pub struct Wired {
    pub log: Arc<LogService>,
    pub tasks: Arc<TasksService>,
}

/// Adds Log and Tasks to `registry`, tied to the runtime `me`.
pub fn install(registry: &mut ServiceRegistry, me: &Weak<Inner>) -> Wired {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let log = Arc::new(LogService::new(
        Arc::clone(&clock),
        Arc::new(Manifests(me.clone())),
        Arc::new(Windows(me.clone())),
    ));
    let tasks = Arc::new(TasksService::new(clock));
    registry.insert(Host::Log(Arc::new(Log(Arc::clone(&log)))));
    registry.insert(Host::Tasks(Arc::new(Tasks(Arc::clone(&tasks)))));
    Wired { log, tasks }
}

/// The stand-in grant these hosts take: they read only the plugin's name.
fn stand_in(grant: &Grant) -> api::Grant {
    api::Grant::new(grant.plugin())
}

/// The `[errors]` of each v2 plugin's manifest.
struct Manifests(Weak<Inner>);

impl Errors for Manifests {
    fn doc(&self, plugin: &str, code: &str) -> Option<ErrorDoc> {
        let inner = self.0.upgrade()?;
        let state = inner.state();
        state
            .plugins
            .get(plugin)?
            .manifest
            .errors
            .get(code)
            .cloned()
    }

    fn developing(&self, _plugin: &str) -> bool {
        cfg!(debug_assertions)
    }
}

/// Problems show as a notice in every window.
struct Windows(Weak<Inner>);

impl Notices for Windows {
    fn notice(&self, text: String, level: Level) {
        let Some(hub) = self.0.upgrade().and_then(|inner| inner.hub.upgrade()) else {
            return;
        };
        hub.deliver(
            None,
            crate::plugins::Shown {
                session_id: None,
                ui: vec![Ui {
                    ui_id: next_ui_id(),
                    piece: UiPiece::Notice { text, level },
                    script: String::new(),
                }],
                windows: BTreeMap::new(),
            },
        );
    }
}

struct Log(Arc<LogService>);

fn fields(fields: Option<JsonObject>) -> Option<api::JsonObject> {
    fields.map(|f| api::JsonObject(f.0))
}

impl h7_api::log::LogHost for Log {
    fn info(
        &self,
        lua: &Lua,
        grant: &Grant,
        message: String,
        f: Option<JsonObject>,
    ) -> mlua::Result<()> {
        self.0.info(lua, &stand_in(grant), message, fields(f))
    }

    fn warn(
        &self,
        lua: &Lua,
        grant: &Grant,
        message: String,
        f: Option<JsonObject>,
    ) -> mlua::Result<()> {
        self.0.warn(lua, &stand_in(grant), message, fields(f))
    }

    fn error(
        &self,
        lua: &Lua,
        grant: &Grant,
        message: String,
        f: Option<JsonObject>,
    ) -> mlua::Result<()> {
        self.0.error(lua, &stand_in(grant), message, fields(f))
    }

    fn problem(
        &self,
        lua: &Lua,
        grant: &Grant,
        code: String,
        vars: Option<Value>,
    ) -> mlua::Result<Value> {
        self.0.problem(lua, &stand_in(grant), code, vars)
    }

    fn fail(
        &self,
        lua: &Lua,
        grant: &Grant,
        code: String,
        vars: Option<Value>,
    ) -> mlua::Result<std::convert::Infallible> {
        self.0.fail(lua, &stand_in(grant), code, vars)
    }
}

struct Tasks(Arc<TasksService>);

impl h7_api::tasks::TasksHost for Tasks {
    fn delay(&self, lua: &Lua, grant: &Grant, ms: f64, f: Function) -> mlua::Result<Value> {
        self.0.delay(lua, &stand_in(grant), ms, f)
    }

    fn every(&self, lua: &Lua, grant: &Grant, ms: f64, f: Function) -> mlua::Result<Value> {
        self.0.every(lua, &stand_in(grant), ms, f)
    }

    fn spawn(&self, lua: &Lua, grant: &Grant, f: Function) -> mlua::Result<Value> {
        self.0.spawn(lua, &stand_in(grant), f)
    }

    fn sleep(&self, lua: &Lua, grant: &Grant, ms: f64) -> mlua::Result<Value> {
        self.0.sleep(lua, &stand_in(grant), ms)
    }

    fn debounce(&self, lua: &Lua, grant: &Grant, ms: f64, f: Function) -> mlua::Result<Function> {
        self.0.debounce(lua, &stand_in(grant), ms, f)
    }

    fn now(&self, lua: &Lua, grant: &Grant) -> mlua::Result<f64> {
        self.0.now(lua, &stand_in(grant))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wired_hosts_are_generated_and_need_no_consent() {
        let mut registry = ServiceRegistry::new();
        install(&mut registry, &Weak::new());
        for name in WIRED {
            assert!(registry.host(name).is_some(), "{name}");
            let service = h7_api::registry::service(name).unwrap();
            assert!(
                !super::super::consent::needs_consent(service, None),
                "{name}"
            );
        }
        // The other generated hosts wired so far come from `wired`.
        let dir = tempfile::tempdir().unwrap();
        super::super::wired::install(&mut registry, &Weak::new(), dir.path());
        for name in h7_api::HOSTED {
            assert_eq!(
                registry.host(name).is_some(),
                WIRED.contains(name) || super::super::wired::WIRED.contains(name),
                "{name}"
            );
        }
    }
}
