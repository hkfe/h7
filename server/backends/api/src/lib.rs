//! H7's `api` backend: light agents that talk to the Claude API with no
//! process (spec 7.3, 11). This crate builds requests and reads the
//! Models API list into the backend's catalog report; Plan 6B sends the
//! requests through the SDK (which adds the key at send time) and maps
//! the stream.

mod backend;
mod catalog;
mod coded;
pub mod codes;
pub mod engine;
pub mod plugin;
mod request;
pub mod stream;
pub mod transport;

pub use backend::{ApiBackend, MANIFEST};
pub use catalog::{models_from_page, models_offered};
pub use plugin::{PluginToolSource, api_tool};
pub use request::{
    ApiMessage, ApiTool, ApiTurn, AssistantBlock, BuildError, Effort, UserBlock, build,
};
