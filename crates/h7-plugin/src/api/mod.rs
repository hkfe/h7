//! The host side of the plugin API: builds the `raw` table of host functions
//! the prelude turns into the public `h7` table.

use std::path::PathBuf;
use std::rc::Rc;

use mlua::{Function, Lua, Table};

use crate::prelude::{self, Prelude};

pub mod basics;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

/// What the host functions of one plugin state work with. It is the state's
/// app data: `lua.app_data_ref::<Rc<ApiContext>>()`.
pub struct ApiContext {
    pub name: String,
    pub version: String,
    pub dir: PathBuf,
    pub data_dir: PathBuf,
    /// Where `h7.log.*` and `print` go. Lines are at most `LOG_LINE_BYTES` long.
    pub log: Box<dyn Fn(LogLevel, String)>,
}

/// Builds `raw`, loads the prelude, sets the global `print` to `h7.log.info`, stores `cx` as app data.
///
/// Call it from the `install_api` closure of `sandbox::build`, which wants
/// the `h7` table of the result.
pub fn install(lua: &Lua, cx: Rc<ApiContext>) -> mlua::Result<Prelude> {
    let raw = lua.create_table()?;
    basics::install(lua, &raw, &cx)?;
    let prelude = prelude::load(lua, raw)?;
    let log: Table = prelude.h7.get("log")?;
    lua.globals().set("print", log.get::<Function>("info")?)?;
    lua.set_app_data(cx);
    Ok(prelude)
}
