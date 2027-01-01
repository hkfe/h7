//! Plugin tools on the `api` backend (plugin API v3 14.1): H7 runs them
//! itself, with no MCP.
//!
//! - **Which.** The thread's `svc/tools` entries named `<plugin>.<tool>`,
//!   read again at the start of each turn ([`PluginToolSource::list`]), so a
//!   plugin that starts or stops changes the next turn's tools.
//! - **Names.** The Messages API takes no dot in a tool name, so the model
//!   sees `<plugin>_<tool>`, the name the MCP endpoint gives too. Events,
//!   approval requests and results carry the H7 name.
//! - **Gate.** Each call is an approval request the thread's gate answers
//!   with `Input::Approval`, as any tool call is. Only then does the
//!   engine run it ([`PluginToolSource::invoke`]).
//! - **Errors.** A failed run or a denial reaches the model worded by its
//!   class ([`h7_svc_tools::model_text`]), never with the next step
//!   written for people.

use h7_backend_runtime::BoxFuture;
use h7_errors::{H7Error, codes};
use h7_services_api::pb::tools::ToolInfo;
use serde_json::{Value, json};

use crate::request::ApiTool;

/// Characters in a tool name the Messages API takes.
pub const MAX_WIRE_NAME: usize = 64;

/// The thread's plugin tools: `svc/tools` in the server, bound to one
/// thread. A backend switch gives the new session the same source.
pub trait PluginToolSource: std::fmt::Debug + Send + Sync + 'static {
    /// The thread's plugin tools, each named `<plugin>.<tool>`.
    fn list(&self) -> BoxFuture<'_, Result<Vec<ApiTool>, H7Error>>;

    /// Runs `name` (`<plugin>.<tool>`) with `input`: its output and
    /// whether that output is an error. The tools service words a tool's
    /// own error for the model; an `Err` is worded here.
    fn invoke<'a>(
        &'a self,
        name: &'a str,
        input: &'a Value,
    ) -> BoxFuture<'a, Result<(String, bool), H7Error>>;
}

/// A `svc/tools` entry as the tool the model is offered, named
/// `<plugin>.<tool>`. A tool with no dot is no plugin tool: `None`. The
/// model reads `model_doc` when the plugin wrote one.
pub fn api_tool(info: &ToolInfo) -> Option<ApiTool> {
    wire_name(&info.name)?;
    let input_schema = serde_json::from_str::<Value>(&info.input_schema_json)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({"type": "object"}));
    let description = (info.model_doc.clone()).unwrap_or_else(|| info.description.clone());
    Some(ApiTool {
        name: info.name.clone(),
        description,
        input_schema,
    })
}

/// `<plugin>.<tool>` as the model sees it, `<plugin>_<tool>`. A plugin's
/// name has no `_`, so the name reads back. `None` for a name with no
/// dot, or one the Messages API would refuse.
pub fn wire_name(h7: &str) -> Option<String> {
    let (plugin, tool) = h7.split_once('.')?;
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let wire = format!("{plugin}_{tool}");
    (ok(plugin) && !plugin.contains('_') && ok(tool) && wire.len() <= MAX_WIRE_NAME).then_some(wire)
}

/// What the model reads when the gate denied a call: `why`, and that the
/// person's rules do not allow it.
pub fn denied(why: &str) -> String {
    h7_svc_tools::model_text(&H7Error::new(codes::APPROVAL_DENIED, why))
}

/// What the model reads when a plugin tool could not run.
pub fn failed(err: &H7Error) -> String {
    h7_svc_tools::model_text(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plugin_tools_get_a_wire_name() {
        assert_eq!(wire_name("notes.search").as_deref(), Some("notes_search"));
        assert_eq!(
            wire_name("notes.search_all").as_deref(),
            Some("notes_search_all")
        );
        let long = format!("notes.{}", "a".repeat(60));
        for none in [
            "search",
            "notes.",
            ".search",
            "my_notes.search",
            "a.b.c",
            &long,
        ] {
            assert_eq!(wire_name(none), None, "{none}");
        }
    }
}
