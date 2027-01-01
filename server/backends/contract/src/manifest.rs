//! `backend.toml`: what a backend can do, its models and limits, how it
//! is installed and detected, and its settings schema (spec 11).
//!
//! A plugin may ship the same format as a preset (`backends/<id>.toml`,
//! [`BackendManifest::parse_preset`]) and model lists
//! (`models/<backend>.toml`, [`ModelList`]); plugin API v3 V2.8.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::accounts::{self, Accounts};
use crate::codes;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendManifest {
    pub backend: BackendInfo,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub models: Vec<ModelSpec>,
    #[serde(default)]
    pub modes: Vec<ModeSpec>,
    pub install: Option<Install>,
    /// Several logins side by side; without it, only the main login.
    pub accounts: Option<Accounts>,
    #[serde(default)]
    pub settings: BTreeMap<String, SettingField>,
    /// How a thread's history reaches it when a thread moves to it
    /// (routes spec 7.3). A backend with this table takes a thread over.
    pub seed: Option<SeedSpec>,
    /// How much of its tool use H7's hook points see (plugin API v3 8.6).
    #[serde(default)]
    pub hooks: HooksSpec,
    /// How its agent gets the tools plugins give (plugin API v3 14.1).
    #[serde(default)]
    pub tools: ToolsSpec,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendInfo {
    pub id: String,
    pub name: String,
    pub kind: BackendKind,
    /// The backend crate's own name of its wire format
    /// (`example-stream-json`, `example-app-server`...): the contract names no
    /// agent, so this is a string, not a closed list.
    pub protocol: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Cli,
    Api,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Capabilities {
    pub fork: bool,
    pub resume: bool,
    pub subagents: SubagentSupport,
    pub sandbox_modes: Vec<String>,
    pub images: bool,
    pub text_deltas: bool,
    pub thinking: bool,
    pub steer: bool,
    /// A message that starts with `/` and a name is a command of its own.
    pub commands: bool,
    /// The backend reports cost (or H7 computes it from prices).
    pub cost: bool,
    pub context: bool,
    pub usage_limits: bool,
    pub mode_live: bool,
    pub model_live: bool,
    pub questions: bool,
    pub effort: EffortWhen,
    /// Efforts every model takes; a model's own add to them.
    pub efforts: Vec<String>,
    /// Its agent can continue a thread another backend started, in place
    /// (the catalog's `Provider.takes_over`), so `/backend` moves the
    /// thread instead of starting a new one. A `[seed]` table says so too
    /// ([`BackendManifest::takes_over`]).
    pub takes_over: bool,
}

/// `[seed]`: what sizes the history H7 sends a backend when a thread
/// moves to it (routes spec 7.3).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedSpec {
    /// The tokens the CLI's own system prompt and tool list take.
    pub reserve_tokens: u64,
    /// The largest seed in bytes, when the CLI caps one input message.
    /// Unset is no cap.
    pub max_bytes: Option<u64>,
    /// Context windows in tokens by model id, for models the live list
    /// gives none for.
    #[serde(default)]
    pub windows: BTreeMap<String, u64>,
}

/// `[hooks]`: how much of its tool use the backend lets H7 see (plugin
/// API v3 8.6). A backend without the table claims nothing: `asked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HooksSpec {
    /// Which tool calls reach H7's approval gate, where `tool.check` runs.
    pub tool_check: Reach,
}

/// How many tool calls a hook point sees on a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reach {
    /// Every tool call reaches the gate before it runs.
    All,
    /// Only the tool calls the backend asks about reach the gate; the
    /// others run without H7 seeing them first.
    #[default]
    Asked,
}

impl Reach {
    /// Its name in `backend.toml` and in the catalog: `all` or `asked`.
    pub fn name(self) -> &'static str {
        match self {
            Reach::All => "all",
            Reach::Asked => "asked",
        }
    }
}

/// `[tools]`: how the backend's agent gets plugin tools (plugin API v3
/// 14.1). A backend without the table offers none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ToolsSpec {
    pub plugin_tools: PluginTools,
    /// How its CLI reaches H7's MCP endpoint, with `plugin_tools = "mcp"`.
    pub transport: McpTransport,
}

/// How an agent gets plugin tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginTools {
    /// Through H7's MCP endpoint for the thread.
    Mcp,
    /// H7 runs them itself: only a backend with no process can.
    Native,
    /// Not at all: a thread shows them as not available on this agent.
    #[default]
    None,
}

impl PluginTools {
    /// Its name in `backend.toml` and in the catalog.
    pub fn name(self) -> &'static str {
        match self {
            PluginTools::Mcp => "mcp",
            PluginTools::Native => "native",
            PluginTools::None => "none",
        }
    }
}

/// How a CLI reaches H7's MCP endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport {
    /// Streamable HTTP on loopback.
    #[default]
    Http,
    /// Standard input and output, through `h7-mcp-shim`.
    Stdio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubagentSupport {
    #[default]
    None,
    /// One opaque child per subagent, with the parent's status.
    Opaque,
    /// A live child per subagent (spec 7.2).
    Mirrored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffortWhen {
    #[default]
    None,
    AtLaunch,
    PerTurn,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Context window, tokens.
    pub context: u64,
    /// Output cap, tokens.
    pub max_output: u64,
    pub price_input_per_mtok: Option<f64>,
    pub price_output_per_mtok: Option<f64>,
    /// Price of cached input read and written, when the backend caches
    /// prompts and H7 computes cost.
    pub price_cache_read_per_mtok: Option<f64>,
    pub price_cache_write_per_mtok: Option<f64>,
    #[serde(default)]
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    #[serde(default = "yes")]
    pub images: bool,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Which of H7's modes it is, if any.
    pub h7: Option<String>,
    /// It runs without asking: it needs bypass consent.
    #[serde(default)]
    pub bypass: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    pub program: String,
    pub min_version: Option<String>,
    /// The last version checked for drift against the fixtures.
    pub checked_version: Option<String>,
    #[serde(default = "version_flag")]
    pub version_args: Vec<String>,
    #[serde(default)]
    pub hint: String,
    /// Variables a running copy of the program sets for the programs it
    /// starts. A new copy never gets them (`BackendManifest::without_nested`).
    #[serde(default)]
    pub nested_env: Vec<String>,
    /// The arguments that start the program's agent mode when a start
    /// names none (`acp` for `opencode acp`).
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingField {
    #[serde(rename = "type")]
    pub kind: SettingKind,
    #[serde(default)]
    pub description: String,
    pub default: Option<toml::Value>,
    #[serde(default)]
    pub choices: Vec<String>,
    /// Filled from the vault; never logged or replicated (spec 8).
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub required: bool,
    /// Copied to clients and replicas; server-only when false (spec 8, 9.2).
    #[serde(default)]
    pub replicated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    String,
    Bool,
    Integer,
    Enum,
    StringList,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionCheck {
    /// The answer holds no version.
    Unknown,
    TooOld {
        min: String,
    },
    Supported,
    /// Newer than the last drift check: it may have changed its format.
    Newer {
        checked: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("backend.toml is not valid")]
    Toml(#[source] toml::de::Error),
    #[error("cannot read {path}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("backend id {0:?} must be lowercase letters, digits and dashes")]
    BadId(String),
    #[error("protocol {0:?} must be lowercase letters, digits and dashes")]
    BadProtocol(String),
    #[error("an api backend must list its models")]
    NoModels,
    #[error("model {0} is listed twice")]
    DuplicateModel(String),
    #[error("{0} models are marked default; at most one may be")]
    DefaultModels(usize),
    #[error("model {id}: {why}")]
    BadModel { id: String, why: String },
    #[error("mode {0} is listed twice")]
    DuplicateMode(String),
    #[error("mode {id}: {why}")]
    BadMode { id: String, why: String },
    /// The `[install]` table is malformed: an empty program or version
    /// command, or a version that is not dotted digits. A bad version
    /// would turn the install check off, so it is refused.
    #[error("install: {why}")]
    BadInstall { why: String },
    #[error("accounts: {why}")]
    BadAccounts { why: String },
    #[error("setting {name}: {why}")]
    Setting { name: String, why: String },
    #[error("seed: {why}")]
    BadSeed { why: String },
    /// A plugin's preset is not one H7 runs: not an ACP agent over a
    /// CLI, no program, or settings to fill in.
    #[error("preset: {why}")]
    BadPreset { why: String },
    /// A plugin's model list is malformed.
    #[error("model list: {why}")]
    BadModelList { why: String },
    #[error("tools: {why}")]
    BadTools { why: String },
}

/// The protocol of every plugin preset: a preset is an ACP agent.
pub const PRESET_PROTOCOL: &str = "acp";

/// The next step comes from the error registry, which holds `BUILTIN`
/// unless a registry without it was installed.
impl h7_errors::Coded for ManifestError {
    fn code(&self) -> h7_errors::Code {
        codes::typed::MANIFEST
    }

    fn next_step(&self) -> Option<String> {
        h7_errors::global()
            .get(codes::typed::MANIFEST)
            .map(|s| s.next.to_owned())
    }
}

fn yes() -> bool {
    true
}

fn version_flag() -> Vec<String> {
    vec!["--version".to_owned()]
}

impl BackendManifest {
    pub fn parse(text: &str) -> Result<BackendManifest, ManifestError> {
        let manifest: BackendManifest = toml::from_str(text).map_err(ManifestError::Toml)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// A plugin's preset (`backends/<id>.toml`): a `backend.toml` for an
    /// ACP agent over a CLI, whose `[install]` names its program. It has
    /// no settings, so it can be picked as it comes.
    pub fn parse_preset(text: &str) -> Result<BackendManifest, ManifestError> {
        let manifest = BackendManifest::parse(text)?;
        let bad = |why: &str| {
            Err(ManifestError::BadPreset {
                why: why.to_owned(),
            })
        };
        if manifest.backend.kind != BackendKind::Cli {
            return bad("kind must be cli");
        }
        if manifest.backend.protocol != PRESET_PROTOCOL {
            return bad("protocol must be acp");
        }
        let Some(install) = &manifest.install else {
            return bad("[install] must name the program");
        };
        if install.args.iter().any(|a| a.contains('\0')) {
            return bad("an argument holds a NUL byte");
        }
        // The version check runs before every start, and consent covers
        // only the program and its arguments: a preset keeps the default.
        if install.version_args != version_flag() {
            return bad("version_args must be left out (it is always --version)");
        }
        if !manifest.settings.is_empty() {
            return bad("a preset has no [settings]");
        }
        // Its login, logout and status commands would run without the
        // person having agreed to them, and its folder could be another
        // provider's login.
        if manifest.accounts.is_some() {
            return bad("a preset has no [accounts]");
        }
        Ok(manifest)
    }

    /// Adds the models of `list` this backend does not list yet, and
    /// returns the ids it already listed (the backend's own entry wins).
    /// Nothing is added when a model does not fit the backend.
    pub fn add_models(&mut self, list: &ModelList) -> Result<Vec<String>, ManifestError> {
        let mut kept = Vec::new();
        let mut skipped = Vec::new();
        for model in &list.models {
            if self.model(&model.id).is_some() {
                skipped.push(model.id.clone());
                continue;
            }
            check_model(model, &self.capabilities.efforts)?;
            kept.push(model.clone());
        }
        self.models.extend(kept);
        Ok(skipped)
    }

    /// Every context window it knows, by model id: `[seed.windows]`, then
    /// each `[[models]]` entry's `context` over it.
    pub fn windows(&self) -> BTreeMap<String, u64> {
        let mut windows = (self.seed.as_ref())
            .map(|s| s.windows.clone())
            .unwrap_or_default();
        for model in &self.models {
            windows.insert(model.id.clone(), model.context);
        }
        windows
    }

    pub fn load(path: &Path) -> Result<BackendManifest, ManifestError> {
        let text = std::fs::read_to_string(path).map_err(|source| ManifestError::Io {
            path: path.display().to_string(),
            source,
        })?;
        BackendManifest::parse(&text)
    }

    /// The model marked default, else the first.
    pub fn default_model(&self) -> Option<&ModelSpec> {
        self.models
            .iter()
            .find(|m| m.default)
            .or_else(|| self.models.first())
    }

    pub fn model(&self, id: &str) -> Option<&ModelSpec> {
        self.models.iter().find(|m| m.id == id)
    }

    /// Whether its agent continues a thread another backend started (the
    /// catalog's `Provider.takes_over`). A `[seed]` table says yes (routes
    /// spec 12, T3); without one, `capabilities.takes_over` says.
    pub fn takes_over(&self) -> bool {
        self.seed.is_some() || self.capabilities.takes_over
    }

    /// A model's context window in tokens: its `[[models]] context`, else
    /// its `[seed.windows]` entry.
    pub fn window(&self, model: &str) -> Option<u64> {
        self.model(model).map(|m| m.context).or_else(|| {
            self.seed
                .as_ref()
                .and_then(|s| s.windows.get(model).copied())
        })
    }

    /// `found` (a `--version` answer) against `install.min_version` and
    /// `install.checked_version`.
    pub fn check_version(&self, found: &str) -> VersionCheck {
        let Some(found) = version_parts(found) else {
            return VersionCheck::Unknown;
        };
        let install = self.install.as_ref();
        if let Some(min) = install.and_then(|i| i.min_version.as_ref())
            && version_parts(min).is_some_and(|m| compare(&found, &m) == Ordering::Less)
        {
            return VersionCheck::TooOld { min: min.clone() };
        }
        if let Some(checked) = install.and_then(|i| i.checked_version.as_ref())
            && version_parts(checked).is_some_and(|c| compare(&found, &c) == Ordering::Greater)
        {
            return VersionCheck::Newer {
                checked: checked.clone(),
            };
        }
        VersionCheck::Supported
    }

    /// The settings as a JSON Schema object, for clients and plugins.
    pub fn settings_schema(&self) -> Value {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for (name, field) in &self.settings {
            let mut property = Map::new();
            let kind = match field.kind {
                SettingKind::String | SettingKind::Enum => json!("string"),
                SettingKind::Bool => json!("boolean"),
                SettingKind::Integer => json!("integer"),
                SettingKind::StringList => json!("array"),
            };
            property.insert("type".into(), kind);
            if field.kind == SettingKind::StringList {
                property.insert("items".into(), json!({"type": "string"}));
            }
            property.insert("description".into(), json!(field.description));
            if field.kind == SettingKind::Enum {
                property.insert("enum".into(), json!(field.choices));
            }
            if let Some(default) = &field.default {
                property.insert(
                    "default".into(),
                    serde_json::to_value(default).unwrap_or(Value::Null),
                );
            }
            if field.secret {
                property.insert("writeOnly".into(), json!(true));
            }
            if field.replicated {
                property.insert("x-h7-replicated".into(), json!(true));
            }
            if field.required {
                required.push(json!(name));
            }
            properties.insert(name.clone(), Value::Object(property));
        }
        let mut schema = Map::new();
        schema.insert("type".into(), json!("object"));
        schema.insert("properties".into(), Value::Object(properties));
        // Draft-04 validators refuse an empty `required`, so it is left out.
        if !required.is_empty() {
            schema.insert("required".into(), Value::Array(required));
        }
        Value::Object(schema)
    }

    fn validate(&self) -> Result<(), ManifestError> {
        let slug = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        };
        if !slug(&self.backend.id) {
            return Err(ManifestError::BadId(self.backend.id.clone()));
        }
        if !slug(&self.backend.protocol) {
            return Err(ManifestError::BadProtocol(self.backend.protocol.clone()));
        }
        if self.backend.kind == BackendKind::Api && self.models.is_empty() {
            return Err(ManifestError::NoModels);
        }
        let mut ids = HashSet::new();
        for model in &self.models {
            if !ids.insert(model.id.as_str()) {
                return Err(ManifestError::DuplicateModel(model.id.clone()));
            }
            check_model(model, &self.capabilities.efforts)?;
        }
        let defaults = self.models.iter().filter(|m| m.default).count();
        if defaults > 1 {
            return Err(ManifestError::DefaultModels(defaults));
        }
        let mut modes = HashSet::new();
        for mode in &self.modes {
            if !modes.insert(mode.id.as_str()) {
                return Err(ManifestError::DuplicateMode(mode.id.clone()));
            }
            check_mode(mode)?;
        }
        if let Some(install) = &self.install {
            check_install(install)?;
        }
        if let Some(accounts) = &self.accounts {
            accounts.check(self)?;
        }
        for (name, field) in &self.settings {
            check_setting(name, field)?;
        }
        if let Some(seed) = &self.seed {
            check_seed(seed)?;
        }
        // Only H7 runs a tool natively, so only a backend with no process
        // of its own can claim it.
        if self.tools.plugin_tools == PluginTools::Native && self.backend.kind != BackendKind::Api {
            return Err(ManifestError::BadTools {
                why: "plugin_tools = \"native\" needs kind = \"api\"".to_owned(),
            });
        }
        Ok(())
    }
}

/// `models/<backend>.toml`: models a plugin adds to a backend's list,
/// each as a `backend.toml` `[[models]]` entry. A list never marks a
/// default: the backend's own default stays.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelList {
    pub models: Vec<ModelSpec>,
}

impl ModelList {
    /// The list, with each model checked as a `[[models]]` entry. An
    /// effort is checked when the list is added to its backend.
    pub fn parse(text: &str) -> Result<ModelList, ManifestError> {
        let list: ModelList = toml::from_str(text).map_err(ManifestError::Toml)?;
        let bad = |why: String| Err(ManifestError::BadModelList { why });
        if list.models.is_empty() {
            return bad("it lists no [[models]]".to_owned());
        }
        let mut ids = HashSet::new();
        for model in &list.models {
            if !ids.insert(model.id.as_str()) {
                return Err(ManifestError::DuplicateModel(model.id.clone()));
            }
            if model.default {
                return bad(format!(
                    "model {} is marked default; only the backend picks its default",
                    model.id
                ));
            }
            // Any effort passes here; `add_models` checks it against the
            // backend's.
            let efforts: Vec<String> = model.default_effort.iter().cloned().collect();
            check_model(model, &efforts)?;
        }
        Ok(list)
    }
}

fn check_seed(seed: &SeedSpec) -> Result<(), ManifestError> {
    let bad = |why: String| Err(ManifestError::BadSeed { why });
    if seed.max_bytes == Some(0) {
        return bad("max_bytes must be above zero".to_owned());
    }
    for (model, window) in &seed.windows {
        if model.is_empty() {
            return bad("a window names no model".to_owned());
        }
        if *window == 0 {
            return bad(format!("the window of {model} must be above zero"));
        }
    }
    Ok(())
}

fn check_model(model: &ModelSpec, backend_efforts: &[String]) -> Result<(), ManifestError> {
    let bad = |why: &str| {
        Err(ManifestError::BadModel {
            id: model.id.clone(),
            why: why.to_owned(),
        })
    };
    if model.id.is_empty() || model.name.is_empty() {
        return bad("id and name must not be empty");
    }
    if model.context == 0 || model.max_output == 0 {
        return bad("context and max_output must be above zero");
    }
    if model.max_output > model.context {
        return bad("max_output must not be above context");
    }
    let price_ok = |p: Option<f64>| p.is_none_or(|p| p.is_finite() && p >= 0.0);
    let prices = [
        model.price_input_per_mtok,
        model.price_output_per_mtok,
        model.price_cache_read_per_mtok,
        model.price_cache_write_per_mtok,
    ];
    if !prices.into_iter().all(price_ok) {
        return bad("prices must be zero or more");
    }
    // A model takes the backend's efforts plus its own.
    if let Some(effort) = &model.default_effort
        && !backend_efforts.contains(effort)
        && !model.efforts.contains(effort)
    {
        return bad("default_effort is not one of its efforts");
    }
    Ok(())
}

fn check_mode(mode: &ModeSpec) -> Result<(), ManifestError> {
    let bad = |why: &str| {
        Err(ManifestError::BadMode {
            id: mode.id.clone(),
            why: why.to_owned(),
        })
    };
    if mode.id.is_empty() || mode.name.is_empty() {
        return bad("id and name must not be empty");
    }
    // The consent gate keys on `bypass`: H7's bypass mode without it would
    // skip the consent.
    if mode.h7.as_deref() == Some("bypassPermissions") && !mode.bypass {
        return bad("h7 = \"bypassPermissions\" needs bypass = true");
    }
    Ok(())
}

fn check_install(install: &Install) -> Result<(), ManifestError> {
    let bad = |why: String| Err(ManifestError::BadInstall { why });
    if install.program.trim().is_empty() {
        return bad("program must not be empty".to_owned());
    }
    if install.version_args.is_empty() {
        return bad("version_args must not be empty".to_owned());
    }
    if let Some(name) = install
        .nested_env
        .iter()
        .find(|n| !accounts::is_env_name(n))
    {
        return bad(format!("nested_env {name:?} is not a variable name"));
    }
    let mut parsed = Vec::new();
    for (name, version) in [
        ("min_version", &install.min_version),
        ("checked_version", &install.checked_version),
    ] {
        let Some(version) = version else {
            parsed.push(None);
            continue;
        };
        let Some(parts) = manifest_version(version) else {
            return bad(format!("{name} {version:?} is not a dotted version"));
        };
        parsed.push(Some(parts));
    }
    if let [Some(min), Some(checked)] = parsed.as_slice()
        && compare(min, checked) == Ordering::Greater
    {
        return bad("min_version is above checked_version".to_owned());
    }
    Ok(())
}

/// A version written in a manifest: dotted digits only (`2.1.346`).
fn manifest_version(text: &str) -> Option<Vec<u64>> {
    text.split('.')
        .map(|p| {
            if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()
        })
        .collect()
}

fn check_setting(name: &str, field: &SettingField) -> Result<(), ManifestError> {
    let bad = |why: &str| {
        Err(ManifestError::Setting {
            name: name.to_owned(),
            why: why.to_owned(),
        })
    };
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return bad("names are lowercase letters, digits and underscores");
    }
    if field.secret && field.default.is_some() {
        return bad("a secret has no default");
    }
    if field.secret && field.replicated {
        return bad("a secret is never replicated");
    }
    if field.required && field.default.is_some() {
        return bad("a required setting has no default");
    }
    if field.kind == SettingKind::Enum && field.choices.is_empty() {
        return bad("an enum lists its choices");
    }
    if field.kind != SettingKind::Enum && !field.choices.is_empty() {
        return bad("only an enum has choices");
    }
    let mut seen = HashSet::new();
    if !field.choices.iter().all(|c| seen.insert(c.as_str())) {
        return bad("a choice is listed twice");
    }
    if field.secret && field.kind != SettingKind::String {
        return bad("a secret is a string");
    }
    let Some(default) = &field.default else {
        return Ok(());
    };
    let fits = match field.kind {
        SettingKind::String => default.is_str(),
        SettingKind::Bool => default.is_bool(),
        SettingKind::Integer => default.is_integer(),
        SettingKind::Enum => default
            .as_str()
            .is_some_and(|d| field.choices.iter().any(|c| c == d)),
        SettingKind::StringList => default
            .as_array()
            .is_some_and(|items| items.iter().all(toml::Value::is_str)),
    };
    if !fits {
        return bad("the default does not fit its type or choices");
    }
    Ok(())
}

/// The version in a `--version` answer: the first word that starts with a
/// digit, cut to its digits and dots (`2.1.353 (Claude Code)` -> [2, 1, 353]).
pub fn version_parts(text: &str) -> Option<Vec<u64>> {
    let word = text
        .split_whitespace()
        .find(|w| w.starts_with(|c: char| c.is_ascii_digit()))?;
    let version: String = word
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let parts: Option<Vec<u64>> = version
        .split('.')
        .filter(|p| !p.is_empty())
        .map(|p| p.parse().ok())
        .collect();
    parts.filter(|p| !p.is_empty())
}

/// Compares versions part by part; a missing part is 0.
fn compare(a: &[u64], b: &[u64]) -> Ordering {
    let len = a.len().max(b.len());
    (0..len)
        .map(|i| a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0)))
        .find(|o| *o != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}
