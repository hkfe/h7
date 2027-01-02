//! The contract every H7 0.6 backend crate implements: bytes from a
//! backend in, normalized [`BackendEvent`]s out. Pure: no processes and no
//! I/O. Only `server/backends/` names an agent (spec 11, 15).

mod accounts;
pub mod agents;
pub mod catalog;
pub mod codes;
mod event;
pub mod lenient;
mod lines;
mod manifest;
mod parser;
pub mod rpc;
#[cfg(feature = "testing")]
pub mod testing;
pub mod tool_view;

pub use accounts::{AccountEnv, AccountEnvError, Accounts, EnvChanges, Notes, Settings};
pub use agents::{AgentTree, SpawnRequest};
pub use catalog::{
    CommandSource, ModelOption, OptionChoice, OptionKind, ProviderCommand, ProviderModel, Risk,
    effort_option, mode_option, mode_risk, with_option,
};
pub use event::*;
pub use lines::{Line, LineBuffer};
pub use manifest::{
    BackendInfo, BackendKind, BackendManifest, Capabilities, EffortWhen, HooksSpec, Install,
    ManifestError, McpTransport, ModeSpec, ModelList, ModelSpec, PRESET_PROTOCOL, PluginTools,
    Reach, SeedSpec, SettingField, SettingKind, SubagentSupport, ToolsSpec, VersionCheck,
    version_parts,
};
pub use parser::{
    Backend, LineHandler, Lines, ParserOptions, StreamParser, TurnGate, opens_turn, replay,
};
pub use tool_view::{H7_LOOK_TOOLS, H7_MCP_PREFIX, ToolKind, ToolView, plugin_tool_name};
