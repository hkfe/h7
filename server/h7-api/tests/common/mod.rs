//! Fake hosts for every hosted service, and a VM with `h7:GetService`.

#![allow(dead_code, clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use h7_api::glue::JsonObject;
use h7_api::notify::{Note, NoteUrgency};
use h7_api::{Grant, Host, ServiceRegistry, clipboard, log, notify, tasks};
use mlua::{Function, Lua, Value};

/// Records each call as `<plugin> <Service>.<Method> <detail>`.
#[derive(Default)]
pub struct Fake {
    pub calls: Mutex<Vec<String>>,
}

impl Fake {
    fn record(&self, grant: &Grant, call: String) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{} {call}", grant.plugin()));
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl tasks::TasksHost for Fake {
    fn delay(&self, _: &Lua, grant: &Grant, ms: f64, _: Function) -> mlua::Result<Value> {
        self.record(grant, format!("Tasks.Delay {ms}"));
        Ok(Value::Nil)
    }

    fn every(&self, _: &Lua, grant: &Grant, ms: f64, _: Function) -> mlua::Result<Value> {
        self.record(grant, format!("Tasks.Every {ms}"));
        Ok(Value::Nil)
    }

    fn spawn(&self, _: &Lua, grant: &Grant, f: Function) -> mlua::Result<Value> {
        self.record(grant, "Tasks.Spawn".into());
        f.call(())
    }

    fn sleep(&self, _: &Lua, grant: &Grant, ms: f64) -> mlua::Result<Value> {
        self.record(grant, format!("Tasks.Sleep {ms}"));
        Ok(Value::Nil)
    }

    fn debounce(&self, _: &Lua, grant: &Grant, ms: f64, f: Function) -> mlua::Result<Function> {
        self.record(grant, format!("Tasks.Debounce {ms}"));
        Ok(f)
    }

    fn now(&self, _: &Lua, grant: &Grant) -> mlua::Result<f64> {
        self.record(grant, "Tasks.Now".into());
        Ok(42.0)
    }
}

impl log::LogHost for Fake {
    fn info(
        &self,
        _: &Lua,
        grant: &Grant,
        message: String,
        fields: Option<JsonObject>,
    ) -> mlua::Result<()> {
        let fields = fields
            .map(|f| serde_json::Value::Object(f.0).to_string())
            .unwrap_or_default();
        self.record(grant, format!("Log.Info {message} {fields}"));
        Ok(())
    }

    fn warn(
        &self,
        _: &Lua,
        grant: &Grant,
        message: String,
        _: Option<JsonObject>,
    ) -> mlua::Result<()> {
        self.record(grant, format!("Log.Warn {message}"));
        Ok(())
    }

    fn error(
        &self,
        _: &Lua,
        grant: &Grant,
        message: String,
        _: Option<JsonObject>,
    ) -> mlua::Result<()> {
        self.record(grant, format!("Log.Error {message}"));
        Ok(())
    }

    fn problem(
        &self,
        lua: &Lua,
        grant: &Grant,
        code: String,
        _: Option<Value>,
    ) -> mlua::Result<Value> {
        self.record(grant, format!("Log.Problem {code}"));
        lua.create_table_from([("code", code)]).map(Value::Table)
    }

    fn fail(
        &self,
        _: &Lua,
        grant: &Grant,
        code: String,
        _: Option<Value>,
    ) -> mlua::Result<std::convert::Infallible> {
        self.record(grant, format!("Log.Fail {code}"));
        Err(mlua::Error::runtime(format!("{}/{code}", grant.plugin())))
    }
}

impl notify::NotifyHost for Fake {
    fn send(&self, _: &Lua, grant: &Grant, note: Note) -> mlua::Result<(bool, Option<Value>)> {
        let urgency = note.urgency.map_or("none", NoteUrgency::as_str);
        self.record(
            grant,
            format!("Notify.Send {} | {} | {urgency}", note.title, note.body),
        );
        Ok((true, None))
    }
}

impl clipboard::ClipboardHost for Fake {
    fn copy(&self, _: &Lua, grant: &Grant, text: String, _: Option<Value>) -> mlua::Result<Value> {
        self.record(grant, format!("Clipboard.Copy {text}"));
        Ok(Value::Boolean(true))
    }

    fn read(&self, lua: &Lua, grant: &Grant, _: Value) -> mlua::Result<Value> {
        self.record(grant, "Clipboard.Read".into());
        lua.create_string("copied").map(Value::String)
    }
}

/// A registry with the fake behind every hosted service.
pub fn registry(fake: &Arc<Fake>) -> Arc<ServiceRegistry> {
    let mut registry = ServiceRegistry::new();
    registry.insert(Host::Tasks(fake.clone()));
    registry.insert(Host::Log(fake.clone()));
    registry.insert(Host::Notify(fake.clone()));
    registry.insert(Host::Clipboard(fake.clone()));
    Arc::new(registry)
}

/// A VM whose global `h7` has `GetService` for `grant`.
pub fn vm(registry: &Arc<ServiceRegistry>, grant: Grant) -> Lua {
    let lua = Lua::new();
    let h7 = lua.create_table().unwrap();
    h7.set(
        "GetService",
        registry.get_service(&lua, Arc::new(grant)).unwrap(),
    )
    .unwrap();
    lua.globals().set("h7", h7).unwrap();
    lua
}

/// A grant declaring every hosted service, with no scopes.
pub fn grant_all(plugin: &str) -> Grant {
    let mut grant = Grant::new(plugin);
    for key in ["tasks", "log", "notify", "clipboard"] {
        grant.declare(key, "^2.0", &[]).unwrap();
    }
    grant
}

/// The error text of a chunk that must fail.
pub fn fails(lua: &Lua, chunk: &str) -> String {
    match lua.load(chunk).exec() {
        Ok(()) => panic!("expected an error from {chunk}"),
        Err(err) => err.to_string(),
    }
}
