//! Stand-in for the parts of h7-api (M1.4) these hosts use: `Grant`, the
//! Json types and the `TasksHost`, `LogHost`, `PromptHost` and `ToolsHost`
//! traits, with the same names and signatures as apigen writes them. Delete
//! this file when h7-api lands, and import from `h7_api` instead.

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
