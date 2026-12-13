//! The manager's side of plugin calls: finds the callee in the running chain.

use std::sync::Weak;
use std::time::Instant;

use futures_util::future::BoxFuture;

use crate::api::peers::{PeerError, Peers};
use crate::manager::PluginManager;

pub(crate) struct ManagerPeers(pub(crate) Weak<PluginManager>);

impl Peers for ManagerPeers {
    fn call(
        &self,
        from: String,
        to: String,
        export: String,
        args: serde_json::Value,
        depth: u32,
        deadline: Instant,
    ) -> BoxFuture<'static, Result<serde_json::Value, PeerError>> {
        let manager = self.0.clone();
        Box::pin(async move {
            let manager = manager.upgrade().ok_or(PeerError::Stopped)?;
            let callee = manager
                .chain()
                .plugins
                .iter()
                .find(|p| p.name() == to)
                .cloned()
                .ok_or_else(|| PeerError::NotFound(format!("plugin {to} is not running")))?;
            drop(manager);
            callee
                .call_export(&from, &export, args, depth, deadline)
                .await
        })
    }

    fn emit(&self, from: &str, name: &str, data: serde_json::Value) {
        let Some(manager) = self.0.upgrade() else {
            return;
        };
        for plugin in manager.chain().plugins.iter() {
            if plugin.loaded().plugin_events.iter().any(|n| n == name) {
                plugin.plugin_event(from, name, data.clone());
            }
        }
    }
}
