//! The event bus. `h7.emit(name, payload?)` publishes
//! `<plugin>.<name>`, and `h7.on("<plugin>.<name>", fn(payload, ctx))`
//! hears it.
//!
//! - The sender is the plugin whose `h7` emits: no plugin can emit under
//!   another's name. `ctx.from` (`{plugin, origin, folder?}`) is set by
//!   H7, and `ctx.depth` counts emits inside bus handlers.
//! - Delivery is asynchronous (once the entry point under way returns),
//!   in order per emitter, at most once. A `*` handler never hears bus
//!   events: those are H7's own.
//! - The payload goes through the strict JSON codec once; each handler
//!   gets its own read-only copy. At most [`MAX_PAYLOAD`] bytes
//!   (`h7/bus_too_large`), a depth of [`MAX_DEPTH`] (`h7/bus_too_deep`)
//!   and [`MAX_RATE`] emits a second per plugin (`h7/bus_rate`).
//!
//! The host forwards built-in and home events to every other runtime.
//! A folder's events stay there except for global handlers that set
//! `from_folders = true`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::error::{Code, H7Error, bad_argument};
use crate::{Origin, PluginId, Registry};

/// The largest payload, encoded.
pub const MAX_PAYLOAD: usize = 64 * 1024;
/// How deep emits inside bus handlers may go.
pub const MAX_DEPTH: u32 = 8;
/// Emits a second, per plugin.
pub const MAX_RATE: usize = 200;
/// Events per runtime, including the one being delivered and those
/// waiting for the host to forward.
pub const MAX_QUEUED: usize = 1024;

/// An event as it travels between runtimes. Only the emitter sets its
/// identity and depth, even when nobody in its own runtime listens.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BusEvent {
    /// `<plugin>.<name>`.
    pub kind: String,
    pub payload: serde_json::Value,
    pub from: PluginId,
    pub depth: u32,
}

/// An event awaiting delivery here.
pub(crate) struct Emitted {
    pub event: BusEvent,
    /// The local file that may still fail to load and take it back.
    /// Empty outside a load, `None` for events from another runtime.
    pub script: Option<String>,
}

/// Whether `name` may follow `<plugin>.`: `^[a-z][a-z0-9_.-]*$`, at most
/// 64 bytes.
pub fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && name.len() <= 64
        && bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
}

/// Whether `kind` (what a handler listens for) is a bus event. H7's own
/// `claude.*` kinds (Claude's hook calls) are not: no plugin may be named
/// `claude`.
pub fn is_bus_kind(kind: &str) -> bool {
    kind.contains('.') && !kind.starts_with("claude.")
}

/// Local emits and incoming events share the same capacity.
pub(crate) fn full(registry: &Registry) -> bool {
    registry.bus.len() + registry.outgoing.len() + usize::from(registry.bus_in_flight) >= MAX_QUEUED
}

/// Whether plugin `from` may emit `name` now, before its payload is
/// encoded: the name, the sender (only a plugin's own `h7.emit`, from its
/// own code), the depth, the queue and the rate.
pub(crate) fn check(
    registry: &mut Registry,
    from: &PluginId,
    name: &str,
) -> mlua::Result<Result<(), H7Error>> {
    if !valid_name(name) {
        return Err(bad_argument(format!(
            "event name {name:?} must be lowercase letters, digits, _ . -, starting with a letter"
        )));
    }
    if registry.acting.as_deref() != Some(from) {
        return Err(bad_argument(
            "h7.emit sends as the plugin it belongs to, from that plugin's own code only",
        ));
    }
    if from.name.contains('.') {
        // `a.b` emitting `c` would be `a.b.c`, as `a` emitting `b.c`.
        return Err(bad_argument(format!(
            "the {} plugin cannot emit: a dot in its name makes its events ambiguous",
            from.label()
        )));
    }
    if registry.bus_depth >= MAX_DEPTH {
        return Ok(Err(H7Error::new(
            Code::BusTooDeep,
            format!("events emitted from bus handlers go at most {MAX_DEPTH} deep"),
        )));
    }
    if full(registry) {
        return Ok(Err(H7Error::new(
            Code::BusRate,
            format!("{MAX_QUEUED} events are waiting to be delivered"),
        )
        .retry(Some(1000))));
    }
    let now = Instant::now();
    let sent = registry.bus_rate.entry(from.key()).or_default();
    while sent
        .front()
        .is_some_and(|&at| now.duration_since(at) >= Duration::from_secs(1))
    {
        sent.pop_front();
    }
    if sent.len() >= MAX_RATE {
        return Ok(Err(H7Error::new(
            Code::BusRate,
            format!("at most {MAX_RATE} events a second"),
        )
        .retry(Some(1000))));
    }
    Ok(Ok(()))
}

/// `h7.emit(name, payload)` for plugin `from`, once [`check`]ed: queued,
/// or why not.
pub(crate) fn emit(
    registry: &mut Registry,
    from: &PluginId,
    name: &str,
    payload: serde_json::Value,
) -> mlua::Result<Result<(), H7Error>> {
    // `claude.*` kinds are Claude's hook calls, which only H7 sends.
    if from.name == "claude" {
        return Ok(Err(H7Error::new(
            Code::BadArgument,
            "claude is H7's own name: a plugin of that name cannot emit",
        )));
    }
    let size = serde_json::to_vec(&payload).map(|v| v.len()).unwrap_or(0);
    if size > MAX_PAYLOAD {
        return Ok(Err(H7Error::new(
            Code::BusTooLarge,
            format!("the payload is {size} bytes; at most {MAX_PAYLOAD}"),
        )));
    }
    let depth = registry.bus_depth + 1;
    registry
        .bus_rate
        .entry(from.key())
        .or_default()
        .push_back(Instant::now());
    registry.bus.push_back(Emitted {
        event: BusEvent {
            kind: format!("{}.{name}", from.name),
            payload,
            from: from.clone(),
            depth,
        },
        script: Some(registry.loading.clone()),
    });
    Ok(Ok(()))
}

/// `ctx.from` for an event from `id`.
pub(crate) fn from_table(lua: &mlua::Lua, id: &PluginId) -> mlua::Result<mlua::Table> {
    let from = lua.create_table()?;
    from.raw_set("plugin", id.name.as_str())?;
    match &id.origin {
        Origin::Builtin => from.raw_set("origin", "builtin")?,
        Origin::Home => from.raw_set("origin", "home")?,
        Origin::Folder(folder) => {
            from.raw_set("origin", "folder")?;
            from.raw_set("folder", folder.display().to_string())?;
        }
        Origin::Dev(_) => from.raw_set("origin", "dev")?,
    }
    from.set_readonly(true);
    Ok(from)
}

/// The queue of emitted events, by the registry.
pub(crate) type Queue = VecDeque<Emitted>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Scripts, Setup, UiPiece};
    use std::sync::{Arc, mpsc};

    #[test]
    fn names() {
        for ok in ["pushed", "status.changed", "a-b_c9"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "Pushed", "9x", ".x", "a b", "a/b", &"x".repeat(65)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn incoming_and_in_flight_events_share_the_queue_limit() {
        let (log, lines) = mpsc::channel();
        let mut scripts = Scripts::load_with(Setup {
            builtin: Some(
                r#"h7.command("go", "go", function() h7.emit("ping") end)
h7.on("builtin.ping", function(_, ctx)
  local ok, err = h7.emit("reply")
  if not ok then ctx.notify(err.code) end
end)
h7.on("remote.ping", function(_, ctx) ctx.notify("received") end)"#,
            ),
            log: Some(Arc::new(move |line| {
                let _ = log.send(line);
            })),
            ..Setup::default()
        });
        let incoming = BusEvent {
            kind: "remote.ping".into(),
            from: PluginId {
                name: "remote".into(),
                origin: Origin::Home,
            },
            payload: serde_json::Value::Null,
            depth: 1,
        };
        // Leave one slot for the ping. Its handler cannot reuse that slot.
        scripts
            .registry
            .borrow_mut()
            .outgoing
            .resize(MAX_QUEUED - 1, incoming.clone());
        assert!(scripts.run_command("go", "", None));
        assert!(
            matches!(&scripts.take_output()[0].piece, UiPiece::Notice { text, .. } if text == "h7/bus_rate")
        );

        scripts.deliver_from_elsewhere(incoming.clone());
        assert!(
            lines
                .try_recv()
                .is_ok_and(|line| line.contains("remote.ping"))
        );
        assert_eq!(scripts.take_outgoing().len(), MAX_QUEUED);
        assert!(scripts.take_output().is_empty());
        assert_eq!(scripts.next_timer(), None);

        scripts.deliver_from_elsewhere(incoming);
        assert!(
            matches!(&scripts.take_output()[0].piece, UiPiece::Notice { text, .. } if text == "received")
        );
    }
}
