//! `h7.http`: HTTP requests the server makes for the plugin, checked against `net` (Task 12).

use std::rc::Rc;

use mlua::{Lua, Table};

use super::ApiContext;

/// What `h7.http` keeps between calls of one plugin.
#[derive(Default)]
pub struct HttpState {}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &[];

pub(super) fn install(_lua: &Lua, _raw: &Table, _cx: &Rc<ApiContext>) -> mlua::Result<()> {
    Ok(())
}
