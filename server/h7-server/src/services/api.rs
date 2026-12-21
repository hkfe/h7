//! Stand-in for the parts of h7-api (M1.4) these hosts use: `Grant`, the
//! Json types and the `TasksHost`, `LogHost`, `SettingsHost` and
//! `StorageHost` traits, with the same names and signatures as apigen
//! writes them. Delete this file when h7-api lands, and import from
//! `h7_api` instead. `Store` and `StoreType` stand in for manifest
//! schema 3's (M2.1): import those from `h7_manifest` then.

/// The calling plugin's grant. Only its name matters to Tasks and Log,
/// which have no scopes.
#[derive(Debug, Clone)]
pub struct Grant {
    plugin: String,
}

impl Grant {
    pub fn new(plugin: impl Into<String>) -> Self {
        Self {
            plugin: plugin.into(),
        }
    }

    pub fn plugin(&self) -> &str {
        &self.plugin
    }
}

/// A Luau `JsonObject`.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonObject(pub serde_json::Map<String, serde_json::Value>);

impl mlua::FromLua for JsonObject {
    fn from_lua(value: mlua::Value, lua: &mlua::Lua) -> mlua::Result<Self> {
        use mlua::LuaSerdeExt;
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
