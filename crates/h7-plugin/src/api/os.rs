//! `h7.os`: desktop notifications and the clipboard (Task 22).

use std::rc::Rc;

use mlua::{Lua, Table};

use super::ApiContext;

/// What `h7.os` keeps between calls of one plugin.
#[derive(Default)]
pub struct OsState {}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &[];

pub(super) fn install(_lua: &Lua, _raw: &Table, _cx: &Rc<ApiContext>) -> mlua::Result<()> {
    Ok(())
}
