//! `plugins.started` / `plugins.stopped` in a plugin's log become its
//! `Plugin` node (decision 8). Both first remove the plugin's subtree, so
//! views of a past incarnation never linger; the view nodes themselves come
//! from Plan 8's `tree.view_set` deriver.

use h7_kernel::{Address, LogEntry};
use h7_services_api::pb::plugins::{StartedEvent, StoppedEvent};
use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Tx};
use prost::Message;

/// The log kinds this deriver reads.
pub const KINDS: [&str; 2] = ["plugins.started", "plugins.stopped"];
/// Bump when the rules below change: old checkpoints and marks are rebuilt.
pub const RULES: u32 = 1;

/// Derives the `Plugin` node at `plugin/<name>` from that plugin's own log.
pub struct PluginDeriver;

fn decode<M: Message + Default>(e: &LogEntry) -> Result<M, DeriveError> {
    M::decode(e.payload.as_ref()).map_err(|err| DeriveError::Payload {
        kind: e.kind.clone(),
        why: err.to_string(),
    })
}

impl Deriver for PluginDeriver {
    fn kinds(&self) -> &'static [&'static str] {
        &KINDS
    }

    fn rules(&self) -> u32 {
        RULES
    }

    fn name(&self) -> &'static str {
        "h7-plugins-host/plugin"
    }

    fn derive(&self, plugin: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        // Only a plugin's own log may shape a `Plugin` node: anything else
        // carrying these kinds would wipe a foreign subtree.
        if plugin.kind() != Some("plugin") {
            return Err(DeriveError::Address(format!(
                "{plugin}: {} on a log that is not a plugin's",
                e.kind
            )));
        }
        // Reads come before the remove: `Tx::get` sees pending ops.
        match e.kind.as_str() {
            "plugins.started" => {
                let s: StartedEvent = decode(e)?;
                let restarts = tx.get(plugin, "restarts").unwrap_or(Value::U64(0));
                tx.remove(plugin);
                tx.set(plugin, "version", s.version);
                tx.set(plugin, "status", "running");
                tx.set(plugin, "runs", s.runs);
                tx.set(plugin, "restarts", restarts);
                for p in ["code", "message", "cause"] {
                    tx.set(plugin, p, "");
                }
            }
            "plugins.stopped" => {
                let s: StoppedEvent = decode(e)?;
                let version = tx.get(plugin, "version").unwrap_or(Value::from(""));
                let runs = tx.get(plugin, "runs").unwrap_or(Value::from("home"));
                tx.remove(plugin);
                tx.set(plugin, "version", version);
                tx.set(plugin, "runs", runs);
                // Held or parked is live kernel state: plugins.list reports it.
                tx.set(plugin, "status", "stopped");
                tx.set(plugin, "restarts", Value::U64(u64::from(s.restarts)));
                tx.set(plugin, "code", s.code);
                tx.set(plugin, "message", s.message);
                tx.set(plugin, "cause", s.cause);
            }
            other => {
                return Err(DeriveError::Payload {
                    kind: other.into(),
                    why: "not a plugins kind".into(),
                });
            }
        }
        Ok(())
    }
}
