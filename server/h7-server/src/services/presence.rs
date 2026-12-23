//! Presence (apis/presence, design spec 5.3): rich presence on a chat
//! app's profile, through the server's [`PresenceProvider`]s.
//!
//! - `Connect{Provider, AppId}` needs the provider in the plugin's
//!   `providers` parameter. The app id is the plugin's to pass and the
//!   provider's to check; empty means H7's own. Core reads no plugin
//!   setting for it.
//! - Each plugin has one activity per provider. The provider shows the
//!   one set last; when that one is cleared, the next latest shows again.
//!   A second `Connect` to the same provider retires the first
//!   connection, as `Remove` does, and the plugin's unload removes them
//!   all.
//! - H7 sends a provider at most one update every [`UPDATE_GAP_MS`]: the
//!   latest. [`PresenceService::tick`] sends what waited; the runtime
//!   calls it about once a second (wired by M3.1).
//! - `Status` reads the provider each time. Its `Changed` signal comes
//!   with the runtime's ReadValue (M3.3).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use h7_lua::Activity;
use mlua::{Lua, Table, Value};

use super::Clock;
use super::api::{Grant, PresenceHost, SCOPE_DENIED, bad_argument, thrown};
use super::sessions::UNAVAILABLE;
use super::value::read_value;
use crate::presence::PresenceProvider;

pub const SERVICE: &str = "Presence";

/// The providers `service.toml` names.
pub const PROVIDERS: &[&str] = &["discord"];

/// The least time between two updates H7 sends one provider.
pub const UPDATE_GAP_MS: u64 = 4_000;

/// The fields of an `Activity`.
const FIELDS: &[&str] = &[
    "Details",
    "State",
    "Start",
    "LargeImage",
    "LargeText",
    "SmallImage",
    "SmallText",
];

/// One plugin's place on a provider.
struct Slot {
    /// The connection that holds it; an older one does nothing.
    conn: u64,
    app_id: Option<String>,
    activity: Option<Activity>,
    /// When the activity was set, in calls: the latest shows.
    set: u64,
}

struct Provider {
    port: Arc<dyn PresenceProvider>,
    /// By plugin.
    slots: BTreeMap<String, Slot>,
    /// What the provider was last told to show.
    showing: Option<Activity>,
    /// When it was told, on the monotonic clock.
    sent_at: Option<u64>,
}

impl Provider {
    /// The activity set last, with its app id.
    fn wanted(&self) -> Option<Activity> {
        let slot = (self.slots.values())
            .filter(|s| s.activity.is_some())
            .max_by_key(|s| s.set)?;
        let mut activity = slot.activity.clone()?;
        activity.app_id = slot.app_id.clone();
        Some(activity)
    }

    /// Tells the provider what to show now, unless that is what it shows
    /// or it was told less than [`UPDATE_GAP_MS`] ago.
    fn settle(&mut self, now: u64) {
        let wanted = self.wanted();
        if wanted == self.showing {
            return;
        }
        if self
            .sent_at
            .is_some_and(|at| now.saturating_sub(at) < UPDATE_GAP_MS)
        {
            return;
        }
        match &wanted {
            Some(activity) => self.port.set(activity.clone()),
            None => self.port.clear(),
        }
        self.showing = wanted;
        self.sent_at = Some(now);
    }
}

#[derive(Default)]
struct State {
    next: u64,
    providers: BTreeMap<String, Provider>,
}

impl State {
    fn bump(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

/// The Presence host. Clones share the state.
#[derive(Clone)]
pub struct PresenceService {
    clock: Arc<dyn Clock>,
    state: Arc<Mutex<State>>,
}

impl PresenceService {
    /// `providers`: the server's, by the name plugins give.
    pub fn new(clock: Arc<dyn Clock>, providers: Vec<(String, Arc<dyn PresenceProvider>)>) -> Self {
        let providers = (providers.into_iter())
            .map(|(name, port)| {
                let provider = Provider {
                    port,
                    slots: BTreeMap::new(),
                    showing: None,
                    sent_at: None,
                };
                (name, provider)
            })
            .collect();
        Self {
            clock,
            state: Arc::new(Mutex::new(State { next: 0, providers })),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends each provider the update that waited for its gap.
    pub fn tick(&self) {
        let now = self.clock.mono_ms();
        for provider in self.state().providers.values_mut() {
            provider.settle(now);
        }
    }

    /// The plugin unloaded: what it showed goes.
    pub fn unload(&self, plugin: &str) {
        let now = self.clock.mono_ms();
        for provider in self.state().providers.values_mut() {
            if provider.slots.remove(plugin).is_some() {
                provider.settle(now);
            }
        }
    }

    /// Runs `change` on the plugin's slot of `provider` if connection
    /// `conn` still holds it, then settles the provider.
    fn with_slot(
        &self,
        provider: &str,
        plugin: &str,
        conn: u64,
        change: impl FnOnce(&mut Slot, u64),
    ) {
        let now = self.clock.mono_ms();
        let mut st = self.state();
        let set = st.bump();
        let Some(p) = st.providers.get_mut(provider) else {
            return;
        };
        let Some(slot) = p.slots.get_mut(plugin).filter(|s| s.conn == conn) else {
            return;
        };
        change(slot, set);
        p.settle(now);
    }

    /// The connection table: `Set`, `Clear`, `Remove` and `Status`.
    fn connection(
        &self,
        lua: &Lua,
        provider: &str,
        plugin: &str,
        conn: u64,
    ) -> mlua::Result<Table> {
        let table = lua.create_table()?;
        let (svc, p, who) = (self.clone(), provider.to_string(), plugin.to_string());
        table.set(
            "Set",
            lua.create_function(move |_, (_this, activity): (Value, Value)| {
                let activity = activity_of(&activity)?;
                svc.with_slot(&p, &who, conn, |slot, set| {
                    slot.activity = Some(activity);
                    slot.set = set;
                });
                Ok(())
            })?,
        )?;
        let (svc, p, who) = (self.clone(), provider.to_string(), plugin.to_string());
        table.set(
            "Clear",
            lua.create_function(move |_, _this: Value| {
                svc.with_slot(&p, &who, conn, |slot, _| slot.activity = None);
                Ok(())
            })?,
        )?;
        let (svc, p, who) = (self.clone(), provider.to_string(), plugin.to_string());
        table.set(
            "Remove",
            lua.create_function(move |_, _this: Value| {
                let now = svc.clock.mono_ms();
                let mut st = svc.state();
                if let Some(p) = st.providers.get_mut(&p)
                    && p.slots.get(&who).is_some_and(|s| s.conn == conn)
                {
                    p.slots.remove(&who);
                    p.settle(now);
                }
                Ok(())
            })?,
        )?;
        let port = self
            .state()
            .providers
            .get(provider)
            .map(|p| Arc::clone(&p.port));
        let status = lua.create_function(move |lua, ()| {
            let status = lua.create_table()?;
            let (state, detail) = match &port {
                Some(port) => (state_of(&port.word()), port.describe()),
                None => ("unavailable", String::new()),
            };
            status.set("State", state)?;
            status.set("Detail", detail)?;
            Ok(status)
        })?;
        table.set("Status", read_value(lua, status)?)?;
        table.set_readonly(true);
        Ok(table)
    }
}

/// `PresenceStatus.State` for a provider's word:
/// - `connecting`: it tries now and again (Discord is not running).
/// - `off`: idle, nothing shows and nothing connects. Nothing was set yet
///   (`unused`) or the activity was cleared (`stopped`); the next Set
///   connects.
/// - `unavailable`: it cannot show anything until the setup changes: no
///   app id, the app id was refused, or this H7 has no such provider
///   (`off`, a build without Discord). Detail says which.
fn state_of(word: &str) -> &'static str {
    match word {
        "connected" => "connected",
        "waiting" => "connecting",
        "unused" | "stopped" => "off",
        _ => "unavailable",
    }
}

/// An optional string field of an activity.
fn text(table: &Table, field: &str) -> mlua::Result<Option<String>> {
    match table.raw_get::<Value>(field)? {
        Value::Nil => Ok(None),
        Value::String(s) => Ok(Some(s.to_str()?.to_string())),
        other => Err(bad_argument(format!(
            "Presence: Activity.{field} must be a string, not a {}",
            other.type_name()
        ))),
    }
}

/// An `Activity` table as the provider's.
fn activity_of(value: &Value) -> mlua::Result<Activity> {
    let Value::Table(table) = value else {
        return Err(bad_argument("Presence: Set takes an Activity table"));
    };
    for pair in table.clone().pairs::<Value, Value>() {
        let (key, _) = pair?;
        let known = match &key {
            Value::String(s) => FIELDS.iter().any(|f| s.as_bytes().as_ref() == f.as_bytes()),
            _ => false,
        };
        if !known {
            let shown = match &key {
                Value::String(s) => s.to_string_lossy(),
                other => format!("{other:?}"),
            };
            return Err(bad_argument(format!(
                "Presence: Activity has no field {shown} (it has {})",
                FIELDS.join(", ")
            )));
        }
    }
    let start = match table.raw_get::<Value>("Start")? {
        Value::Nil => None,
        Value::Integer(n) if n >= 0 => Some(n.unsigned_abs()),
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Value::Number(n) if (0.0..1e15).contains(&n) => Some(n as u64),
        _ => {
            return Err(bad_argument(
                "Presence: Activity.Start is Unix seconds, a number of 0 or more",
            ));
        }
    };
    Ok(Activity {
        details: text(table, "Details")?,
        state: text(table, "State")?,
        start,
        large_image: text(table, "LargeImage")?,
        large_text: text(table, "LargeText")?,
        small_image: text(table, "SmallImage")?,
        small_text: text(table, "SmallText")?,
        ..Activity::default()
    })
}

impl PresenceHost for PresenceService {
    fn connect(&self, lua: &Lua, grant: &Grant, opts: Table) -> mlua::Result<Value> {
        let provider: String = match opts.raw_get::<Value>("Provider")? {
            Value::String(s) => s.to_str()?.to_string(),
            _ => return Err(bad_argument("Presence:Connect: Provider is a string")),
        };
        if !PROVIDERS.contains(&provider.as_str()) {
            return Err(bad_argument(format!(
                "Presence:Connect: no provider {provider:?} (there is {})",
                PROVIDERS.join(", ")
            )));
        }
        if !grant.param(SERVICE, "providers").contains(&provider) {
            return Err(thrown(
                SCOPE_DENIED,
                format!(
                    "{} may not show presence on {provider}: add it to providers under [services] presence in plugin.toml",
                    grant.plugin()
                ),
            ));
        }
        let app_id = match opts.raw_get::<Value>("AppId")? {
            Value::Nil => None,
            Value::String(s) => Some(s.to_str()?.trim().to_string()).filter(|id| !id.is_empty()),
            _ => return Err(bad_argument("Presence:Connect: AppId is a string")),
        };
        let plugin = grant.plugin().to_string();
        let conn = {
            let now = self.clock.mono_ms();
            let mut st = self.state();
            let conn = st.bump();
            let Some(p) = st.providers.get_mut(&provider) else {
                return Err(thrown(
                    UNAVAILABLE,
                    format!("Presence:Connect: this H7 has no {provider} provider"),
                ));
            };
            if let Some(id) = &app_id
                && let Err(why) = p.port.check_app_id(id)
            {
                return Err(bad_argument(format!("Presence:Connect: AppId {why}")));
            }
            let slot = Slot {
                conn,
                app_id,
                activity: None,
                set: 0,
            };
            p.slots.insert(plugin.clone(), slot);
            p.settle(now);
            conn
        };
        self.connection(lua, &provider, &plugin, conn)
            .map(Value::Table)
    }
}

#[cfg(test)]
mod tests;
