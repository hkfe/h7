//! Presence and Clipboard for v2 plugins: what reaches past H7's own
//! windows, the user's chat profile and their clipboard.
//!
//! Presence goes through the hub's provider (Discord, or `Off` in a
//! build without it); the runtime ticks the host on its pump, so an
//! update held back for its gap still goes out. Clipboard asks a window
//! (`clipboard.copy` and `clipboard.read`) and waits for its reply off
//! the plugin's worker. A read works only while a command or key the
//! user ran in that window runs; anywhere else its Future gives nil.

use std::sync::{Arc, Weak};
use std::time::Duration;

use h7_api::Grant;
use h7_api::error::bad_argument;
use h7_lua::Activity;
use h7_protocol::{ServerMessage, caps};
use mlua::{Lua, Table, Value};

use super::Inner;
use super::system::later;
use super::wired::{Core, stand_in};
use crate::presence::PresenceProvider;
use crate::services::api::PresenceHost as _;
use crate::services::clipboard::{ClipboardHost, Windows};
use crate::services::{Caller, tasks};

/// The window a command or key runs for, while its Run runs.
pub(super) const INVOKED_WINDOW: &str = "h7.v2.invoked_window";

/// The hub's presence provider, once the hub is there; nothing before.
pub struct HubPresence(pub Weak<Inner>);

impl HubPresence {
    fn port(&self) -> Option<Arc<dyn PresenceProvider>> {
        let hub = self.0.upgrade()?.hub.upgrade()?;
        Some(Arc::clone(&hub.presence))
    }
}

impl PresenceProvider for HubPresence {
    fn set(&self, activity: Activity) {
        if let Some(port) = self.port() {
            port.set(activity);
        }
    }

    fn clear(&self) {
        if let Some(port) = self.port() {
            port.clear();
        }
    }

    fn word(&self) -> String {
        self.port().map_or_else(|| "off".into(), |p| p.word())
    }

    fn describe(&self) -> String {
        (self.port()).map_or_else(|| "the server is starting".into(), |p| p.describe())
    }

    fn check_app_id(&self, id: &str) -> Result<(), String> {
        self.port().map_or(Ok(()), |p| p.check_app_id(id))
    }

    // The hub stops its provider itself.
    fn stop(&self, _wait: Duration) {}
}

/// `h7:GetService("Presence")`.
pub(super) fn presence_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let mut stand_in = stand_in(grant);
    for (name, values) in core.params_of(grant.plugin(), "presence") {
        let values: Vec<&str> = values.iter().map(String::as_str).collect();
        stand_in = stand_in.with_param("Presence", &name, &values);
    }
    let presence = core.presence.clone();
    let methods = lua.create_table()?;
    methods.raw_set(
        "Connect",
        lua.create_function(move |lua, (_this, opts): (Value, Table)| {
            presence.connect(lua, &stand_in, opts)
        })?,
    )?;
    methods.set_readonly(true);
    Ok(methods)
}

/// The windows a copy or read goes to, through the hub.
pub struct HubWindows(pub Weak<Inner>);

impl Windows for HubWindows {
    /// Clients do not say which window has focus yet: the newest.
    fn focused(&self) -> Option<u64> {
        let hub = self.0.upgrade()?.hub.upgrade()?;
        (hub.clients().into_iter())
            .filter(|c| c.window && c.caps.iter().any(|cap| cap == caps::CLIPBOARD))
            .map(|c| c.conn)
            .max()
    }

    fn send(&self, win: u64, message: ServerMessage) -> bool {
        let hub = self.0.upgrade().and_then(|inner| inner.hub.upgrade());
        hub.is_some_and(|hub| hub.send_with_cap(win, caps::CLIPBOARD, message))
    }
}

/// Clipboard over the generated table.
pub struct Clipboard {
    pub me: Weak<Inner>,
    pub host: ClipboardHost,
}

/// A window's id from a Window handle or a number.
fn window_id(value: &Value) -> Option<u64> {
    match value {
        Value::Table(t) => t.raw_get::<Option<u64>>("Id").ok().flatten(),
        Value::Integer(n) => u64::try_from(*n).ok(),
        Value::Number(n) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as u64),
        _ => None,
    }
}

/// The window `win` names, for `Clipboard:<method>`: nil is `None` (the
/// focused window, for Copy), and anything that is not a Window or a
/// window id is `h7/bad_argument`, so a wrong argument is not taken for
/// nil and the text does not go to another window.
fn window_arg(win: &Value, method: &str) -> mlua::Result<Option<u64>> {
    if win.is_nil() {
        return Ok(None);
    }
    window_id(win).map(Some).ok_or_else(|| {
        bad_argument(format!(
            "Clipboard:{method} takes a Window, not {}",
            win.type_name()
        ))
    })
}

/// A Future that has `value` already.
fn settled(lua: &Lua, value: Value) -> mlua::Result<Value> {
    let (future, promise) = tasks::promise(lua)?;
    promise.resolve(lua, value);
    Ok(future)
}

/// Runs `work` on a runtime of its own: the host waits with tokio.
fn blocking<T>(work: impl std::future::Future<Output = T>) -> Result<T, h7_lua::error::H7Error> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(|e| crate::services::error("h7/unavailable", e.to_string()))?;
    Ok(runtime.block_on(work))
}

impl h7_api::clipboard::ClipboardHost for Clipboard {
    fn copy(
        &self,
        lua: &Lua,
        grant: &Grant,
        text: String,
        win: Option<Value>,
    ) -> mlua::Result<Value> {
        let win = window_arg(&win.unwrap_or(Value::Nil), "Copy")?;
        let (host, caller) = (self.host.clone(), Caller::new(grant.plugin()));
        later(
            lua,
            &self.me,
            grant.plugin(),
            move || blocking(host.copy(&caller, &text, win))?,
            |_, copied| Ok(Value::Boolean(copied)),
        )
    }

    fn read(&self, lua: &Lua, grant: &Grant, win: Value) -> mlua::Result<Value> {
        let win = window_arg(&win, "Read")?
            .ok_or_else(|| bad_argument("Clipboard:Read takes a Window, not nil"))?;
        let invoked: Option<u64> = lua.named_registry_value(INVOKED_WINDOW)?;
        if invoked != Some(win) {
            return settled(lua, Value::Nil);
        }
        let (host, caller) = (self.host.clone(), Caller::new(grant.plugin()));
        later(
            lua,
            &self.me,
            grant.plugin(),
            move || blocking(host.read(&caller, true, Some(win), win))?,
            |lua, text| match text {
                Some(text) => Ok(Value::String(lua.create_string(text)?)),
                None => Ok(Value::Nil),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(result: mlua::Result<Option<u64>>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn a_window_argument_is_a_window_an_id_or_nil() {
        let lua = Lua::new();
        let window = lua.create_table().unwrap();
        window.raw_set("Id", 7).unwrap();
        assert_eq!(window_arg(&Value::Table(window), "Copy").unwrap(), Some(7));
        assert_eq!(window_arg(&Value::Integer(3), "Copy").unwrap(), Some(3));
        assert_eq!(window_arg(&Value::Number(4.0), "Copy").unwrap(), Some(4));
        assert_eq!(window_arg(&Value::Nil, "Copy").unwrap(), None);
    }

    #[test]
    fn anything_else_is_a_bad_argument_not_the_focused_window() {
        let lua = Lua::new();
        let bad = [
            Value::String(lua.create_string("not a window").unwrap()),
            Value::Integer(-1),
            Value::Number(1.5),
            Value::Boolean(true),
            Value::Table(lua.create_table().unwrap()),
        ];
        for value in bad {
            let message = code(window_arg(&value, "Copy"));
            assert!(message.contains("h7/bad_argument"), "{message}");
            assert!(
                message.contains("Clipboard:Copy takes a Window"),
                "{message}"
            );
        }
        let message = code(window_arg(&Value::Integer(-1), "Read"));
        assert!(
            message.contains("Clipboard:Read takes a Window, not integer"),
            "{message}"
        );
    }
}
