//! Loads a plugin's code: `src/init.luau`, with `require("./name")` for its
//! other files (each runs once; a cycle is an error; nothing outside src/).
//!
//! The files run in the VM's own globals. After the sandbox (`rt::Vm`)
//! those are the plugin's writable table, so a global one file sets is
//! there for its other files and for its handlers later. Each file is a
//! chunk named `@src/<name>.luau`, as `Vm::exec` names its chunks: an
//! error reads `src/init.luau:3: ...` and a budget overrun names the file.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use mlua::chunk::ChunkMode;
use mlua::{Lua, Value};

use crate::error::bad_argument;

/// Runs `code/init.luau` (`code` is the plugin's `src/` folder) and makes
/// `require` for it and for every file it loads. `require` stays in the
/// plugin's globals, so a handler may still require a file later; a file
/// already loaded is not run again.
pub fn load(lua: &Lua, code: &Path) -> mlua::Result<()> {
    let state = Rc::new(RefCell::new(Loading::default()));
    // `require("./init")` from a file init loads is a cycle.
    state.borrow_mut().active.insert("init".to_string());
    let require = {
        let state = Rc::clone(&state);
        let root = code.to_path_buf();
        lua.create_function(move |lua, name: Value| {
            let name = match name {
                Value::String(name) => name.to_str()?.to_string(),
                other => {
                    return Err(bad_argument(format!(
                        "require takes a path like \"./name\", not a {}",
                        other.type_name()
                    )));
                }
            };
            require(lua, &root, &state, &name)
        })?
    };
    lua.globals().raw_set("require", require)?;
    let result = run_file(lua, code, "init");
    state.borrow_mut().active.remove("init");
    result.map(|_| ())
}

#[derive(Default)]
struct Loading {
    /// What each loaded file returned (`true` for nothing), by module.
    done: BTreeMap<String, Value>,
    /// The files loading now, for the cycle check.
    active: BTreeSet<String>,
}

/// `./a/b` (or `./a/b.luau`) to `a/b`. Anything else is refused: no `./`,
/// `..`, a root, a drive, a backslash or an empty name. The name is the
/// module's key, so every spelling of one file gives the same one:
/// `./a/./b` and `./a//b` are `a/b`, and on a file system that ignores
/// case (Windows, macOS) the name is lower-cased, so `./A` is `./a`.
fn module_name(name: &str) -> mlua::Result<String> {
    let rel = name.strip_prefix("./").ok_or_else(|| {
        bad_argument(format!(
            "require({name:?}): a plugin requires its own files as \"./name\""
        ))
    })?;
    let rel = rel.strip_suffix(".luau").unwrap_or(rel);
    let outside = rel.is_empty()
        || rel.contains(['\\', ':'])
        || Path::new(rel)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)));
    if outside {
        return Err(bad_argument(format!(
            "require({name:?}): only files under src/, as \"./name\" or \"./folder/name\""
        )));
    }
    let parts: Vec<&str> = Path::new(rel)
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    let key = parts.join("/");
    if cfg!(any(windows, target_os = "macos")) {
        Ok(key.to_lowercase())
    } else {
        Ok(key)
    }
}

fn require(
    lua: &Lua,
    root: &Path,
    state: &Rc<RefCell<Loading>>,
    name: &str,
) -> mlua::Result<Value> {
    let module = module_name(name)?;
    let done = state.borrow().done.get(&module).cloned();
    if let Some(value) = done {
        return Ok(value);
    }
    if !state.borrow_mut().active.insert(module.clone()) {
        return Err(mlua::Error::runtime(format!(
            "require({name:?}): a require cycle through src/{module}.luau"
        )));
    }
    // No borrow is held while the file runs: it may require others.
    let result = run_file(lua, root, &module);
    state.borrow_mut().active.remove(&module);
    // A file that returns nothing is loaded all the same.
    let value = match result? {
        Value::Nil => Value::Boolean(true),
        value => value,
    };
    state.borrow_mut().done.insert(module, value.clone());
    Ok(value)
}

/// Runs `src/<module>.luau` as text (never as bytecode), without a
/// leading BOM, and returns what it returns.
fn run_file(lua: &Lua, root: &Path, module: &str) -> mlua::Result<Value> {
    let file = format!("src/{module}.luau");
    let path: PathBuf = root.join(format!("{module}.luau"));
    let source = std::fs::read_to_string(&path)
        .map_err(|e| mlua::Error::runtime(format!("cannot read {file}: {e}")))?;
    let source = source.strip_prefix('\u{feff}').unwrap_or(&source);
    lua.load(source)
        .set_name(format!("@{file}"))
        .set_mode(ChunkMode::Text)
        .eval()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_names_stay_under_src() {
        assert_eq!(module_name("./a").ok().as_deref(), Some("a"));
        assert_eq!(module_name("./a.luau").ok().as_deref(), Some("a"));
        assert_eq!(module_name("./ui/list").ok().as_deref(), Some("ui/list"));
        assert_eq!(module_name("./ui/./list").ok().as_deref(), Some("ui/list"));
        assert_eq!(module_name("./ui//list").ok().as_deref(), Some("ui/list"));
        for bad in [
            "a",
            "./",
            "../a",
            "./a/../../b",
            "./.",
            "/etc/x",
            "./C:/x",
            "./a\\b",
            ".//abs",
        ] {
            let err = module_name(bad).err().map(|e| e.to_string());
            assert!(
                err.as_deref()
                    .is_some_and(|e| e.contains("h7/bad_argument")),
                "{bad}: {err:?}"
            );
        }
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn module_names_ignore_case_where_the_file_system_does() {
        assert_eq!(module_name("./UI/List").ok().as_deref(), Some("ui/list"));
    }
}
