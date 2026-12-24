//! Stand-in for the parts of h7-api (M1.4) these hosts use: `Grant`, the
//! Json types and the `TasksHost`, `LogHost`, `PromptHost`, `ToolsHost`,
//! `SettingsHost`, `StorageHost`, `SessionsHost`, `WindowsHost`,
//! `ChatHost`, `HistoryHost`, `PresenceHost` and `PluginsHost` traits,
//! with the same names and signatures as apigen writes them (`PluginsHost`
//! has only the methods M4.10 hosts; M6's `PluginsManage` has the rest).
//! Delete this file when h7-api lands, and import from `h7_api` instead.
//! `Store` and `StoreType` stand in for manifest schema 3's (M2.1):
//! import those from `h7_manifest` then.

use std::collections::{BTreeMap, BTreeSet};

/// The calling plugin's grant: its name, the scopes it holds of each
/// service it declares, and the parameters it gives them (h7-api's
/// `Grant`, same methods).
#[derive(Debug, Clone)]
pub struct Grant {
    plugin: String,
    services: BTreeMap<String, BTreeSet<String>>,
    /// By service, then parameter: `Presence` `providers` = `["discord"]`.
    params: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

/// What a named scope implies, from each `service.toml` (h7-api reads the
/// registry instead).
const IMPLIES: &[(&str, &str, &[&str])] = &[
    ("Sessions", "drive", &["read"]),
    ("Sessions", "swap", &["read"]),
    ("Sessions", "bypass", &["drive"]),
    ("Chat", "write", &["read"]),
    ("History", "read", &["usage"]),
];

impl Grant {
    /// A plugin that declares nothing yet.
    pub fn new(plugin: impl Into<String>) -> Self {
        Self {
            plugin: plugin.into(),
            services: BTreeMap::new(),
            params: BTreeMap::new(),
        }
    }

    pub fn plugin(&self) -> &str {
        &self.plugin
    }

    /// Adds a declared service (by name: `Sessions`) with its scopes and
    /// what they imply.
    pub fn declare(&mut self, service: &str, scopes: &[&str]) {
        let granted = self.services.entry(service.to_string()).or_default();
        let mut todo: Vec<&str> = scopes.to_vec();
        while let Some(scope) = todo.pop() {
            if granted.insert(scope.to_string()) {
                for (svc, name, implied) in IMPLIES {
                    if *svc == service && *name == scope {
                        todo.extend(implied.iter());
                    }
                }
            }
        }
    }

    /// [`Grant::declare`], for building a grant in one expression.
    pub fn with(mut self, service: &str, scopes: &[&str]) -> Self {
        self.declare(service, scopes);
        self
    }

    /// Gives a declared service's list parameter (`providers`), declaring
    /// the service if it is not yet.
    pub fn with_param(mut self, service: &str, name: &str, values: &[&str]) -> Self {
        self.declare(service, &[]);
        let params = self.params.entry(service.to_string()).or_default();
        params.insert(
            name.to_string(),
            values.iter().map(|v| v.to_string()).collect(),
        );
        self
    }

    /// A list parameter of a declared service; empty when not given.
    ///
    /// This is the untyped shape: the host reads the raw list on each call
    /// (Presence `providers`). M4.3 checks Exec `programs` into a typed
    /// `ExecParams` instead. Checking params against `service.toml`
    /// belongs to manifest load (M1.4, M2.1), not to the hosts. M3.1 uses
    /// the typed shape: each service with params builds its `*Params`
    /// once at load, and this getter goes then.
    pub fn param(&self, service: &str, name: &str) -> &[String] {
        (self.params.get(service))
            .and_then(|p| p.get(name))
            .map_or(&[], Vec::as_slice)
    }

    /// Whether the plugin holds the scope, declared or implied.
    pub fn has(&self, service: &str, scope: &str) -> bool {
        (self.services.get(service)).is_some_and(|s| s.contains(scope))
    }

    /// What a scoped method checks before it does anything:
    /// `h7/scope_denied`, naming the scope.
    pub fn require(&self, service: &str, scope: &str) -> mlua::Result<()> {
        if self.has(service, scope) {
            return Ok(());
        }
        Err(thrown(
            SCOPE_DENIED,
            format!(
                "{} needs the {scope} scope of {service}: add it to [services] {} in plugin.toml",
                self.plugin,
                service.to_lowercase()
            ),
        ))
    }
}

pub const SCOPE_DENIED: &str = "h7/scope_denied";

/// A Luau `JsonObject`.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonObject(pub serde_json::Map<String, serde_json::Value>);

impl mlua::FromLua for JsonObject {
    fn from_lua(value: mlua::Value, lua: &mlua::Lua) -> mlua::Result<Self> {
        use mlua::LuaSerdeExt;
        h7_api::glue::check_json_size(&value)?;
        lua.from_value(value)
            .map(JsonObject)
            .map_err(|err| bad_argument(format!("not a JSON object: {err}")))
    }
}

pub const BAD_ARGUMENT: &str = "h7/bad_argument";

/// A thrown error with its code: `"h7/bad_argument: <message>"`.
pub fn thrown(code: &str, message: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(format!("{code}: {message}"))
}

pub fn bad_argument(message: impl std::fmt::Display) -> mlua::Error {
    thrown(BAD_ARGUMENT, message)
}

/// What H7 does for `h7:GetService("Tasks")`.
pub trait TasksHost: Send + Sync {
    /// Once, after ms.
    fn delay(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        ms: f64,
        fn_: mlua::Function,
    ) -> mlua::Result<mlua::Value>;

    /// Every ms (at least 250).
    fn every(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        ms: f64,
        fn_: mlua::Function,
    ) -> mlua::Result<mlua::Value>;

    /// Run fn as its own task after the current entry returns.
    fn spawn(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        fn_: mlua::Function,
    ) -> mlua::Result<mlua::Value>;

    /// Resolves after ms. A task that awaits it still ends 60 s after it
    /// started; longer waits belong in `Every` or `Delay`.
    fn sleep(&self, lua: &mlua::Lua, grant: &Grant, ms: f64) -> mlua::Result<mlua::Value>;

    /// A function that calls fn once, ms after the last of a burst of calls.
    fn debounce(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        ms: f64,
        fn_: mlua::Function,
    ) -> mlua::Result<mlua::Function>;

    /// Server time, Unix milliseconds (the fake clock in tests).
    fn now(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<f64>;
}

/// What H7 does for `h7:GetService("Prompt")`.
pub trait PromptHost: Send + Sync {
    /// A chip above the composer of every window on the thread: its
    /// handle, or nil and `h7/prompt_full` (8 chips, 64 KiB per body).
    fn attach(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        session: mlua::Value,
        block: mlua::Table,
    ) -> mlua::Result<(mlua::Value, mlua::Value)>;

    /// Every chip on a thread, from every plugin.
    fn chips(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        session: mlua::Value,
    ) -> mlua::Result<mlua::Value>;
}

/// What H7 does for `h7:GetService("Log")`.
pub trait LogHost: Send + Sync {
    fn info(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        message: String,
        fields: Option<JsonObject>,
    ) -> mlua::Result<()>;

    fn warn(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        message: String,
        fields: Option<JsonObject>,
    ) -> mlua::Result<()>;

    fn error(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        message: String,
        fields: Option<JsonObject>,
    ) -> mlua::Result<()>;

    /// Show problem "<plugin>/<code>" from plugin.toml [errors] and record
    /// it. Returns the error value.
    fn problem(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        code: String,
        vars: Option<mlua::Value>,
    ) -> mlua::Result<mlua::Value>;

    /// Problem, then raise it.
    fn fail(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        code: String,
        vars: Option<mlua::Value>,
    ) -> mlua::Result<std::convert::Infallible>;
}

/// What H7 does for `h7:GetService("Tools")`.
pub trait ToolsHost: Send + Sync {
    /// Serve a tool declared in plugin.toml [tools.<name>].
    fn register(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        spec: mlua::Table,
    ) -> mlua::Result<mlua::Value>;

    /// The `Called` signal: fires for every call of this plugin's tools,
    /// after the gate answered.
    fn called(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<mlua::Value>;
}

/// What H7 does for `h7:GetService("Settings")`. Each getter returns a
/// `ReadValue`.
pub trait SettingsHost: Send + Sync {
    fn bool(&self, lua: &mlua::Lua, grant: &Grant, key: String) -> mlua::Result<mlua::Value>;

    /// An optional bool setting with no default: nil while unset.
    fn maybe_bool(&self, lua: &mlua::Lua, grant: &Grant, key: String) -> mlua::Result<mlua::Value>;

    /// int and float settings.
    fn number(&self, lua: &mlua::Lua, grant: &Grant, key: String) -> mlua::Result<mlua::Value>;

    fn maybe_number(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        key: String,
    ) -> mlua::Result<mlua::Value>;

    /// string, enum, path and model settings.
    fn string(&self, lua: &mlua::Lua, grant: &Grant, key: String) -> mlua::Result<mlua::Value>;

    fn maybe_string(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        key: String,
    ) -> mlua::Result<mlua::Value>;

    /// list settings (of strings; other items come as their text).
    fn list(&self, lua: &mlua::Lua, grant: &Grant, key: String) -> mlua::Result<mlua::Value>;

    fn maybe_list(&self, lua: &mlua::Lua, grant: &Grant, key: String) -> mlua::Result<mlua::Value>;

    /// The settings as a folder sees them.
    fn for_(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        folder: mlua::Value,
    ) -> mlua::Result<mlua::Value>;

    /// The `Changed` signal. apigen does not bind signals yet, so the
    /// stand-in reads it through a method.
    fn changed(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<mlua::Value>;
}

/// `Storage:Usage()`: bytes in use across the plugin's stores, and its
/// quota.
#[derive(Debug, Clone, PartialEq)]
pub struct StoreUsage {
    pub bytes: f64,
    pub quota: f64,
}

impl mlua::IntoLua for StoreUsage {
    fn into_lua(self, lua: &mlua::Lua) -> mlua::Result<mlua::Value> {
        let table = lua.create_table()?;
        table.set("Bytes", self.bytes)?;
        table.set("Quota", self.quota)?;
        Ok(mlua::Value::Table(table))
    }
}

/// What H7 does for `h7:GetService("Storage")`.
pub trait StorageHost: Send + Sync {
    /// A store plugin.toml declares.
    fn get_store(&self, lua: &mlua::Lua, grant: &Grant, name: String) -> mlua::Result<mlua::Value>;

    /// A store declared with record = true.
    fn get_record(&self, lua: &mlua::Lua, grant: &Grant, name: String)
    -> mlua::Result<mlua::Value>;

    /// Turn data of an older store version into the current one.
    fn migrate(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        store: String,
        from_version: f64,
        fn_: mlua::Function,
    ) -> mlua::Result<()>;

    fn usage(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<StoreUsage>;
}

/// Stand-in for `h7_manifest::Store` of manifest schema 3 (M2.1): one
/// `[storage.stores.<name>]`, same fields.
#[derive(Debug, Clone)]
pub struct Store {
    /// `global`, `folder` or `thread`.
    pub scope: String,
    /// 1 or more; a bump needs a migration.
    pub version: u32,
    pub schema: StoreType,
    /// One value per target.
    pub record: bool,
    /// A thread store a fork copies.
    pub inherit: bool,
}

/// Stand-in for `h7_manifest::StoreType` (M2.1): `"string"`, `"number"`,
/// `"boolean"` or `"any"`, with `[]` for a list and `?` for optional, or a
/// table of them.
#[derive(Debug, Clone, PartialEq)]
pub enum StoreType {
    Atom {
        base: String,
        list: bool,
        optional: bool,
    },
    Table(std::collections::BTreeMap<String, StoreType>),
}

/// What H7 does for `h7:GetService("Sessions")`. The `Session` handles
/// it returns carry their own methods.
pub trait SessionsHost: Send + Sync {
    /// Every thread the server holds, dormant ones included.
    fn all(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<mlua::Value>;

    fn get(&self, lua: &mlua::Lua, grant: &Grant, id: String) -> mlua::Result<mlua::Value>;

    /// The thread whose chat id (or earlier alias) is chatId.
    fn by_chat(&self, lua: &mlua::Lua, grant: &Grant, chat_id: String)
    -> mlua::Result<mlua::Value>;

    /// One of the service's signals, by name (`Opened`, `TurnEnded`...).
    /// apigen does not bind signals yet, so the stand-in reads them
    /// through a method.
    fn signal(&self, lua: &mlua::Lua, grant: &Grant, name: String) -> mlua::Result<mlua::Value>;
}

/// What H7 does for `h7:GetService("Windows")`. The `Window` handles it
/// returns carry their own methods.
pub trait WindowsHost: Send + Sync {
    /// Every open window.
    fn all(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<mlua::Value>;

    /// The window that last had a key or click, if any.
    fn focused(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<mlua::Value>;

    fn get(&self, lua: &mlua::Lua, grant: &Grant, id: f64) -> mlua::Result<mlua::Value>;

    /// Windows showing the thread.
    fn showing(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        session: mlua::Value,
    ) -> mlua::Result<mlua::Value>;

    /// `Opened` or `Closed`, as [`SessionsHost::signal`].
    fn signal(&self, lua: &mlua::Lua, grant: &Grant, name: String) -> mlua::Result<mlua::Value>;
}

/// What H7 does for `h7:GetService("Chat")`. A `session` argument is a
/// Session handle from Sessions.
pub trait ChatHost: Send + Sync {
    fn get(&self, lua: &mlua::Lua, grant: &Grant, chat_id: String) -> mlua::Result<mlua::Value>;

    /// The chat behind a thread, once it has an id.
    fn of(&self, lua: &mlua::Lua, grant: &Grant, session: mlua::Value)
    -> mlua::Result<mlua::Value>;

    /// The thread's stored entries, oldest first (at most `limit`, default
    /// 500, the newest kept): a `Future<{Entry}>`.
    fn transcript(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        session: mlua::Value,
        limit: Option<f64>,
    ) -> mlua::Result<mlua::Value>;

    /// Name it; "" removes the name. Returns the cleaned name.
    fn rename(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        session: mlua::Value,
        name: String,
    ) -> mlua::Result<Option<String>>;

    fn pin(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        session: mlua::Value,
        pinned: bool,
    ) -> mlua::Result<()>;

    /// A new thread with this thread's transcript: a `Future<Session>`.
    fn fork(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        session: mlua::Value,
        opts: Option<mlua::Table>,
    ) -> mlua::Result<mlua::Value>;

    /// The `Changed` signal, as [`SessionsHost::signal`].
    fn changed(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<mlua::Value>;
}

/// What H7 does for `h7:GetService("History")`. Every method returns a
/// `Future`.
pub trait HistoryHost: Send + Sync {
    fn usage(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        opts: Option<mlua::Table>,
    ) -> mlua::Result<mlua::Value>;

    fn plugin_usage(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        opts: Option<mlua::Table>,
    ) -> mlua::Result<mlua::Value>;

    /// One batch of chat summaries after cursor.
    fn scan(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        cursor: Option<String>,
    ) -> mlua::Result<mlua::Value>;

    /// A stored chat's entries.
    fn read(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        chat_id: String,
        limit: Option<f64>,
    ) -> mlua::Result<mlua::Value>;
}

/// What H7 does for `h7:GetService("Presence")`.
pub trait PresenceHost: Send + Sync {
    /// Connect to a provider plugin.toml lists: `{Provider, AppId?}`. A
    /// `PresenceConnection`.
    fn connect(
        &self,
        lua: &mlua::Lua,
        grant: &Grant,
        opts: mlua::Table,
    ) -> mlua::Result<mlua::Value>;
}

/// What H7 does for `h7:GetService("Plugins")`, M4.10's part: `Export`
/// and `Get` need no scope, `All` and `Registry` need `manage`. The
/// manager's writes, `Costs`, `Log` and `Health` are M6's
/// `services::plugins::PluginsManage`.
pub trait PluginsHost: Send + Sync {
    /// Publish this plugin's exports (once, at load).
    fn export(&self, lua: &mlua::Lua, grant: &Grant, api: mlua::Table) -> mlua::Result<()>;

    /// A dependency's exports, loading it if lazy.
    fn get(&self, lua: &mlua::Lua, grant: &Grant, name: String) -> mlua::Result<mlua::Value>;

    /// The `All` property. apigen does not bind properties yet, so the
    /// stand-in reads it through a method.
    fn all(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<mlua::Value>;

    fn registry(&self, lua: &mlua::Lua, grant: &Grant) -> mlua::Result<mlua::Value>;
}
