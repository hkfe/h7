//! `plugins.started` / `plugins.stopped` in a plugin's log become its
//! `Plugin` node (decision 8). Both first remove the plugin's subtree, so
//! nodes of a past incarnation (its panels among them) never linger.
//! `plugins.panel_set` / `plugins.panel_removed` set and remove its
//! `Panel` nodes at `plugin/<name>/panel/<id>` (spec 9.6).
//! `plugins.refused` sets its `refusals` rows (contract spec 8.1); a stop
//! keeps them, a start clears them until the host writes them again.
//! `plugins.health_set` sets its `health` items and `health_ms` (plugin API
//! v3 16.3); a start or a stop clears them.
//!
//! The typed props (contract spec 6.1) go beside the old strings: `state`
//! beside `status`, `trust` from the started entry, and `capability`
//! (`plugin:<name>.v<major>`) while the plugin runs. Waiting, parked and
//! broken are live kernel state, not logged: `plugins.list` reports them.

use bytes::Bytes;
use h7_kernel::{Address, LogEntry};
use h7_services_api::pb::plugins::{
    HealthSetEvent, PanelRemovedEvent, PanelSetEvent, PluginState, RefusedEvent, StartedEvent,
    StoppedEvent,
};
use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Tx, child};
use prost::Message;

/// The log kinds this deriver reads.
pub const KINDS: [&str; 6] = [
    "plugins.started",
    "plugins.stopped",
    "plugins.panel_set",
    "plugins.panel_removed",
    "plugins.refused",
    "plugins.health_set",
];
/// Bump when the rules below change: old checkpoints and marks are rebuilt.
pub const RULES: u32 = 6;

/// Derives the `Plugin` node at `plugin/<name>` from that plugin's own log.
pub struct PluginDeriver;

fn decode<M: Message + Default>(e: &LogEntry) -> Result<M, DeriveError> {
    M::decode(e.payload.as_ref()).map_err(|err| DeriveError::Payload {
        kind: e.kind.clone(),
        why: err.to_string(),
    })
}

/// A list property: each item is the message's protobuf encoding, which
/// clients decode with the generated type.
fn list<M: Message>(items: &[M]) -> Value {
    Value::List(
        items
            .iter()
            .map(|m| Value::Bytes(Bytes::from(m.encode_to_vec())))
            .collect(),
    )
}

/// An enum prop's value: its number.
fn state(s: PluginState) -> Value {
    Value::I64(i64::from(s as i32))
}

/// The capability a running plugin gives, `plugin:<name>.v<major>`. None
/// when its version is not semver.
pub fn capability(name: &str, version: &str) -> Option<String> {
    let v = semver::Version::parse(version).ok()?;
    Some(format!("plugin:{name}.v{}", v.major))
}

/// A panel event names the plugin it is for; it must be the log's own.
fn own(plugin: &Address, name: &str, e: &LogEntry) -> Result<(), DeriveError> {
    if plugin.id() == Some(name) {
        Ok(())
    } else {
        Err(DeriveError::Payload {
            kind: e.kind.clone(),
            why: format!("it names the plugin {name:?}, in the log of {plugin}"),
        })
    }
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
                tx.set(plugin, "status", "running");
                tx.set(plugin, "state", state(PluginState::Running));
                if let Some(trust) = s.trust {
                    tx.set(plugin, "trust", Value::I64(i64::from(trust)));
                }
                if let Some(c) = plugin.id().and_then(|name| capability(name, &s.version)) {
                    tx.set(plugin, "capability", c);
                }
                tx.set(plugin, "version", s.version);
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
                let trust = tx.get(plugin, "trust");
                let refusals = tx.get(plugin, "refusals");
                tx.remove(plugin);
                tx.set(plugin, "version", version);
                tx.set(plugin, "runs", runs);
                // Held or parked is live kernel state: plugins.list reports it.
                tx.set(plugin, "status", "stopped");
                tx.set(plugin, "state", state(PluginState::Stopped));
                // Where it comes from stays; the capability goes with it.
                if let Some(trust) = trust {
                    tx.set(plugin, "trust", trust);
                }
                // What it was refused stays: the author's fix still holds.
                if let Some(refusals) = refusals {
                    tx.set(plugin, "refusals", refusals);
                }
                tx.set(plugin, "restarts", Value::U64(u64::from(s.restarts)));
                tx.set(plugin, "code", s.code);
                tx.set(plugin, "message", s.message);
                tx.set(plugin, "cause", s.cause);
                // The envelope beside the old strings (error codes spec 9.3).
                if let Some(p) = s.problem {
                    tx.set(
                        plugin,
                        "problem",
                        Value::Bytes(Bytes::from(p.encode_to_vec())),
                    );
                }
            }
            // The panel is set whole: `title` and `elements` both change.
            "plugins.panel_set" => {
                let p: PanelSetEvent = decode(e)?;
                own(plugin, &p.name, e)?;
                let panel = child(plugin, "panel", &p.id)?;
                tx.set(&panel, "title", p.title);
                tx.set(&panel, "elements", list(&p.elements));
            }
            "plugins.panel_removed" => {
                let p: PanelRemovedEvent = decode(e)?;
                own(plugin, &p.name, e)?;
                let panel = child(plugin, "panel", &p.id)?;
                tx.remove(&panel);
            }
            // The rows are set whole.
            "plugins.refused" => {
                let r: RefusedEvent = decode(e)?;
                own(plugin, &r.name, e)?;
                tx.set(plugin, "refusals", list(&r.refusals));
            }
            // The items are set whole, with when they were found.
            "plugins.health_set" => {
                let h: HealthSetEvent = decode(e)?;
                own(plugin, &h.name, e)?;
                tx.set(plugin, "health", list(&h.items));
                tx.set(plugin, "health_ms", Value::Time(h.at_ms));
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
