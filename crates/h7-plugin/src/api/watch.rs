//! `h7.fs.watch`: file watching with debouncing and ignore globs (Task 9).

use std::rc::Rc;

use mlua::{Lua, Table};

use super::ApiContext;

/// What `h7.fs.watch` keeps between calls of one plugin.
#[derive(Default)]
pub struct WatchState {}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &[];

pub(super) fn install(_lua: &Lua, _raw: &Table, _cx: &Rc<ApiContext>) -> mlua::Result<()> {
    Ok(())
}
