//! The backend side of the services (Plan 7 decision 11): only `backends/`
//! names an agent (spec 15), so what turns backend data into service
//! messages lives here, never in `services/impl`.

mod catalog;
mod codec;
mod history;
pub mod offers;

pub use catalog::{
    BUILTIN_SOURCE, ManifestCatalog, backend_info, catalog, claude_model_label, mark_models,
    plugin_info, plugin_source,
};
pub use codec::SchemaCodec;
pub use history::{ClaudeHistory, TEXT_MAX, entry};
