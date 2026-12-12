//! Input-box hooks: `h7.mention` and `h7.input` (Task 14).

use std::rc::Rc;

use mlua::{Lua, Table};

use super::ApiContext;

/// What `the input hooks` keeps between calls of one plugin.
#[derive(Default)]
pub struct InputState {}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &[];

pub(super) fn install(_lua: &Lua, _raw: &Table, _cx: &Rc<ApiContext>) -> mlua::Result<()> {
    Ok(())
}
