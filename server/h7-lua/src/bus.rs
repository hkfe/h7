//! The event bus, within one runtime: `h7.emit(name, payload?)` publishes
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
//! Reaching other runtimes (a folder's) is a later step.

use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::error::{Code, H7Error, bad_argument};
use crate::{Origin, PluginId, Registry};

/// The largest payload, encoded.
pub const MAX_PAYLOAD: usize = 64 * 1024;
/// How deep emits inside bus handlers may go.
pub const MAX_DEPTH: u32 = 8;
/// Emits a second, per plugin.
pub const MAX_RATE: usize = 200;
/// Events waiting to be delivered, in a runtime.
pub const MAX_QUEUED: usize = 1024;

/// An emitted event on its way.
pub(crate) struct Emitted {
    /// `<plugin>.<name>`.
    pub kind: String,
    pub payload: serde_json::Value,
    pub from: Rc<PluginId>,
    /// The file that emitted it: one that fails to load takes it back.
    pub script: String,
    pub depth: u32,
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

/// Whether `kind` (what a handler listens for) is a bus event.
pub fn is_bus_kind(kind: &str) -> bool {
    kind.contains('.')
}

/// Whether plugin `from` may emit `name` now, before its payload is
/// encoded: the name, the sender (only a plugin's own `h7.emit`, from its
/// own code), the depth, the queue and the rate.
pub(crate) fn check(
    registry: &mut Registry,
    from: &Rc<PluginId>,
    name: &str,
) -> mlua::Result<Result<(), H7Error>> {
    if !valid_name(name) {
        return Err(bad_argument(format!(
            "event name {name:?} must be lowercase letters, digits, _ . -, starting with a letter"
        )));
    }
    match &registry.acting {
        Some(acting) if **acting == **from => {}
        _ => {
            return Err(bad_argument(
                "h7.emit sends as the plugin it belongs to, from that plugin's own code only",
            ));
        }
    }
    if from.name.contains('.') {
        // `a.b` emitting `c` would be `a.b.c`, as `a` emitting `b.c`.
        return Err(bad_argument(format!(
            "the {} plugin cannot emit: a dot in its name makes its events ambiguous",
            from.label()
        )));
    }
    if registry.bus_depth + 1 > MAX_DEPTH {
        return Ok(Err(H7Error::new(
            Code::BusTooDeep,
            format!("events emitted from bus handlers go at most {MAX_DEPTH} deep"),
        )));
    }
    if registry.bus.len() >= MAX_QUEUED {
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
    from: &Rc<PluginId>,
    name: &str,
    payload: serde_json::Value,
) -> mlua::Result<Result<(), H7Error>> {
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
    let script = registry.running.clone();
    registry.bus.push_back(Emitted {
        kind: format!("{}.{name}", from.name),
        payload,
        from: Rc::clone(from),
        script,
        depth,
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
    }
    from.set_readonly(true);
    Ok(from)
}

/// The queue of emitted events, by the registry.
pub(crate) type Queue = VecDeque<Emitted>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["pushed", "status.changed", "a-b_c9"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "Pushed", "9x", ".x", "a b", "a/b", &"x".repeat(65)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
