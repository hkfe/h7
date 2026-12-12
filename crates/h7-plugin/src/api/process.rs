//! `h7.process`: long-running child processes with streamed output (Task 8).

use std::rc::Rc;

use mlua::{Lua, Table};

use super::ApiContext;

/// What `h7.process` keeps between calls of one plugin.
#[derive(Default)]
pub struct ProcessState {}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &[];

pub(super) fn install(_lua: &Lua, _raw: &Table, _cx: &Rc<ApiContext>) -> mlua::Result<()> {
    Ok(())
}
