//! The user's Luau scripts. They see the core API and a few UI hooks:
//!
//! ```lua
//! h7.command("hello", "Say hello", function(args, ctx)
//!   ctx.session:send("Say hello to " .. args)
//! end)
//! h7.on("turn_ended", function(event, ctx)
//!   ctx.status(string.format("$%.2f", event.cost_usd))
//! end)
//! ```
//!
//! Scripts are the user's own code and are trusted. An error in one is
//! reported and never stops H7.

mod api;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use h7_core::{Event, Session};
use mlua::{Function, Lua, LuaSerdeExt};

/// Something a script wants the user to see.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    Notify(String),
    Error(String),
}

/// A `/` command a script added.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptCommand {
    pub name: String,
    pub description: String,
    /// The file that added it, e.g. `hello.luau`.
    pub script: String,
}

/// What scripts registered, shared with the Lua callbacks.
#[derive(Default)]
struct Registry {
    /// The script being loaded.
    loading: String,
    commands: Vec<(ScriptCommand, String, Function)>,
    handlers: Vec<(String, String, Function)>,
    segments: BTreeMap<String, String>,
    output: Vec<Output>,
}

pub struct Scripts {
    dirs: Vec<PathBuf>,
    lua: Lua,
    registry: Rc<RefCell<Registry>>,
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
}

impl Scripts {
    /// Loads every `*.luau` file in `dirs` (missing folders are fine).
    pub fn load(dirs: Vec<PathBuf>) -> Scripts {
        let mut scripts = Scripts {
            dirs,
            lua: Lua::new(),
            registry: Rc::default(),
            stamps: Vec::new(),
        };
        scripts.reload();
        scripts
    }

    /// Reloads all scripts when a file was added, changed or removed.
    pub fn reload_if_changed(&mut self) -> bool {
        if stamps(&self.dirs) == self.stamps {
            return false;
        }
        self.reload();
        true
    }

    fn reload(&mut self) {
        let output = std::mem::take(&mut self.registry.borrow_mut().output);
        self.lua = Lua::new();
        self.registry = Rc::new(RefCell::new(Registry {
            output,
            ..Registry::default()
        }));
        self.stamps = stamps(&self.dirs);
        if let Err(e) = api::install(&self.lua, &self.registry) {
            self.error("h7", &e);
            return;
        }
        for (path, _) in self.stamps.clone() {
            let name = script_name(&path);
            self.registry.borrow_mut().loading = name.clone();
            let result = fs::read_to_string(&path)
                .map_err(mlua::Error::external)
                .and_then(|code| self.lua.load(code).set_name(format!("@{name}")).exec());
            if let Err(e) = result {
                self.error(&name, &e);
            }
        }
    }

    pub fn commands(&self) -> Vec<ScriptCommand> {
        self.registry
            .borrow()
            .commands
            .iter()
            .map(|(c, ..)| c.clone())
            .collect()
    }

    /// Runs script command `name`. False if no script has it.
    pub fn run_command(&mut self, name: &str, args: &str, session: &Session) -> bool {
        let found = self
            .registry
            .borrow()
            .commands
            .iter()
            .find(|(c, ..)| c.name == name)
            .map(|(_, script, f)| (script.clone(), f.clone()));
        let Some((script, function)) = found else {
            return false;
        };
        let result = api::context(&self.lua, &self.registry, &script, session)
            .and_then(|ctx| function.call::<()>((args, ctx)));
        if let Err(e) = result {
            self.error(&script, &e);
        }
        true
    }

    /// Passes a core event to the scripts listening for its type (or `*`).
    pub fn dispatch(&mut self, event: &Event, session: &Session) {
        if self.registry.borrow().handlers.is_empty() {
            return;
        }
        let value = match self.lua.to_value(event) {
            Ok(value) => value,
            Err(e) => return self.error("h7", &e),
        };
        let kind: String = value
            .as_table()
            .and_then(|t| t.get("type").ok())
            .unwrap_or_default();
        let handlers: Vec<(String, Function)> = self
            .registry
            .borrow()
            .handlers
            .iter()
            .filter(|(wanted, ..)| wanted == "*" || *wanted == kind)
            .map(|(_, script, f)| (script.clone(), f.clone()))
            .collect();
        for (script, function) in handlers {
            let result = api::context(&self.lua, &self.registry, &script, session)
                .and_then(|ctx| function.call::<()>((value.clone(), ctx)));
            if let Err(e) = result {
                self.error(&script, &e);
            }
        }
    }

    /// Status-line segments, one per script that set one.
    pub fn status_segments(&self) -> Vec<String> {
        self.registry
            .borrow()
            .segments
            .values()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect()
    }

    /// Notifications and errors since the last call.
    pub fn take_output(&mut self) -> Vec<Output> {
        std::mem::take(&mut self.registry.borrow_mut().output)
    }

    fn error(&self, script: &str, error: &mlua::Error) {
        let text = error.to_string();
        let first = text.lines().next().unwrap_or_default();
        self.registry
            .borrow_mut()
            .output
            .push(Output::Error(format!("script {script}: {first}")));
    }
}

fn script_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The script files and their change times, sorted by path.
fn stamps(dirs: &[PathBuf]) -> Vec<(PathBuf, Option<SystemTime>)> {
    let mut found: Vec<_> = dirs
        .iter()
        .flat_map(|dir| fs::read_dir(dir).into_iter().flatten())
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "luau") && p.is_file())
        .map(|p| {
            let time = fs::metadata(&p).and_then(|m| m.modified()).ok();
            (p, time)
        })
        .collect();
    found.sort();
    found
}
