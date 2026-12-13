//! Plugin to plugin: `require("@lib")`, `h7.export`, `h7.plugins.call`, `h7.emit` (Tasks 17-19).

use std::rc::Rc;

use mlua::{Lua, Table};

use super::ApiContext;

/// What `the plugin-to-plugin API` keeps between calls of one plugin.
#[derive(Default)]
pub struct PeerState {}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &["libraries"];

pub(super) fn install(_lua: &Lua, _raw: &Table, _cx: &Rc<ApiContext>) -> mlua::Result<()> {
    Ok(())
}

/// How a plugin thread reaches the other plugins (calls, events). Implemented by the manager.
pub trait Peers: Send + Sync {}
