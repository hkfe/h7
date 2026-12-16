//! The user's Luau scripts. They see the core API and the plugin UI pieces:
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
//! `h7` also has `theme(name, colors)`, `key(key, description, fn(ctx),
//! opts?)`, `config(key)` and `sessions()`. `ctx` has `session` (nil
//! without one), `size` (`{columns, rows}` when a key sent it),
//! `notify(text, level?)`, `status(text_or_spans, style?)`,
//! `pick(title, options, fn(index))`, `panel(key, title, lines)`,
//! `screen(key, lines, opts?)`, `popup(key, box, on_key?)`, `close(key)`,
//! `label(target, text)` and `action(name, arg?)`. What scripts show comes
//! out of [`Scripts::take_output`] as protocol UI pieces; the theme and
//! keys out of [`Scripts::lasting`].
//!
//! H7's bundled scripts load like the user's. A user script with the same
//! file name replaces one, and `plugins.disabled` in `config.toml` turns
//! one off.
//!
//! Scripts are the user's own code and are trusted. An error in one is
//! reported and never stops H7.

mod api;
mod ui;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use h7_core::{Core, Session};
pub use h7_protocol::{KeyBinding, Level, SessionInfo, UiPiece};
use mlua::{Function, Lua, LuaSerdeExt};
use serde::Serialize;

/// A UI piece a script wants shown. `ui_id`s are unique in the process.
#[derive(Debug, Clone, PartialEq)]
pub struct Ui {
    pub ui_id: String,
    pub piece: UiPiece,
}

/// A `/` command a script added.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptCommand {
    pub name: String,
    pub description: String,
    /// The file that added it, e.g. `hello.luau`.
    pub script: String,
    /// It comes from the embedded built-in script, not the user's.
    pub builtin: bool,
}

/// What to load.
#[derive(Default)]
pub struct Setup {
    /// Folders of `*.luau` files (missing folders are fine).
    pub dirs: Vec<PathBuf>,
    /// An embedded script loaded first, as `builtin.luau`; its commands are
    /// H7's own and go before the user's.
    pub builtin: Option<&'static str>,
    /// H7's bundled scripts: file name and code, loaded after the built-in
    /// one and before the user's.
    pub bundled: Vec<(&'static str, &'static str)>,
    /// Bundled scripts not to load, by file name with or without `.luau`.
    pub disabled: Vec<String>,
    /// Gives scripts `h7.rename_chat`, `h7.pin_chat` and `h7.config`.
    pub core: Option<Arc<Core>>,
    /// Gives scripts `h7.sessions()`.
    pub sessions: Option<SessionList>,
}

/// Every session the server has.
pub type SessionList = Arc<dyn Fn() -> Vec<SessionInfo> + Send + Sync>;

/// The window size a key came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Size {
    pub columns: u32,
    pub rows: u32,
}

/// An open screen or popup that takes keys.
struct View {
    script: String,
    on_key: Option<Function>,
    session: Option<Session>,
}

/// A pick-list waiting for its answer.
struct Pick {
    script: String,
    function: Function,
    session: Option<Session>,
}

/// What scripts registered, shared with the Lua callbacks.
#[derive(Default)]
struct Registry {
    /// The script being loaded.
    loading: String,
    commands: Vec<(ScriptCommand, Function)>,
    handlers: Vec<(String, String, Function)>,
    picks: BTreeMap<String, Pick>,
    output: Vec<Ui>,
    theme: Option<UiPiece>,
    keys: Vec<(KeyBinding, String, Function)>,
    views: BTreeMap<String, View>,
}

impl Registry {
    fn show(&mut self, piece: UiPiece) -> String {
        let ui_id = next_ui_id();
        self.output.push(Ui {
            ui_id: ui_id.clone(),
            piece,
        });
        ui_id
    }
}

static NEXT_UI_ID: AtomicU64 = AtomicU64::new(1);

/// A fresh `ui_id`, unique in the process.
pub fn next_ui_id() -> String {
    format!("u{}", NEXT_UI_ID.fetch_add(1, Ordering::Relaxed))
}

pub struct Scripts {
    setup: Setup,
    lua: Lua,
    registry: Rc<RefCell<Registry>>,
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
}

impl Scripts {
    /// Loads every `*.luau` file in `dirs`.
    pub fn load(dirs: Vec<PathBuf>) -> Scripts {
        Scripts::load_with(Setup {
            dirs,
            ..Setup::default()
        })
    }

    pub fn load_with(setup: Setup) -> Scripts {
        let mut scripts = Scripts {
            setup,
            lua: Lua::new(),
            registry: Rc::default(),
            stamps: Vec::new(),
        };
        scripts.reload();
        scripts
    }

    /// Reloads all scripts when a file was added, changed or removed.
    pub fn reload_if_changed(&mut self) -> bool {
        if stamps(&self.setup.dirs) == self.stamps {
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
        self.stamps = stamps(&self.setup.dirs);
        if let Err(e) = api::install(&self.lua, &self.registry, &self.setup) {
            self.error("h7", &e);
            return;
        }
        if let Some(code) = self.setup.builtin {
            self.exec(BUILTIN, code.to_string());
        }
        let users: Vec<String> = self.stamps.iter().map(|(p, _)| script_name(p)).collect();
        for (name, code) in self.setup.bundled.clone() {
            let off = self
                .setup
                .disabled
                .iter()
                .any(|d| d == name || format!("{d}.luau") == name);
            if !off && !users.iter().any(|u| u == name) {
                self.exec(name, code.to_string());
            }
        }
        for (path, _) in self.stamps.clone() {
            let name = script_name(&path);
            match fs::read_to_string(&path) {
                Ok(code) => self.exec(&name, code),
                Err(e) => self.error(&name, &mlua::Error::external(e)),
            }
        }
    }

    fn exec(&mut self, name: &str, code: String) {
        self.registry.borrow_mut().loading = name.to_string();
        if let Err(e) = self.lua.load(code).set_name(format!("@{name}")).exec() {
            self.error(name, &e);
        }
    }

    /// Commands in the order a name is resolved in: built-ins first.
    pub fn commands(&self) -> Vec<ScriptCommand> {
        let registry = self.registry.borrow();
        let mut commands: Vec<_> = registry.commands.iter().map(|(c, _)| c.clone()).collect();
        commands.sort_by_key(|c| !c.builtin);
        commands
    }

    /// Runs command `name`, a built-in before a user's. False if no script
    /// has it.
    pub fn run_command(&mut self, name: &str, args: &str, session: Option<&Session>) -> bool {
        let found = {
            let registry = self.registry.borrow();
            let mut matching: Vec<_> = registry
                .commands
                .iter()
                .filter(|(c, _)| c.name == name)
                .collect();
            matching.sort_by_key(|(c, _)| !c.builtin);
            matching.first().map(|(c, f)| (c.script.clone(), f.clone()))
        };
        let Some((script, function)) = found else {
            return false;
        };
        self.call(&script, &function, session, None, args);
        true
    }

    /// The theme a script set and the keys scripts bound, for clients to
    /// keep.
    pub fn lasting(&self) -> Vec<Ui> {
        let registry = self.registry.borrow();
        let bindings = registry.keys.iter().map(|(b, ..)| b.clone()).collect();
        registry
            .theme
            .iter()
            .cloned()
            .chain([UiPiece::Keys { bindings }])
            .map(|piece| Ui {
                ui_id: next_ui_id(),
                piece,
            })
            .collect()
    }

    /// Runs the script bound to `key`. False if none is.
    pub fn key(&mut self, key: &str, session: Option<&Session>, size: Size) -> bool {
        let found = self
            .registry
            .borrow()
            .keys
            .iter()
            .rev()
            .find(|(b, ..)| b.key == key)
            .map(|(_, script, f)| (script.clone(), f.clone()));
        let Some((script, function)) = found else {
            return false;
        };
        self.with_ctx(&script, session, Some(size), |ctx| function.call(ctx));
        true
    }

    /// Passes `key` (or `tick`) to the open screen or popup `view`. False
    /// if it is not open or takes no keys.
    pub fn view_key(
        &mut self,
        view: &str,
        key: &str,
        session: Option<&Session>,
        size: Size,
    ) -> bool {
        let found = self.registry.borrow().views.get(view).and_then(|v| {
            let session = v.session.clone().or_else(|| session.cloned());
            Some((v.script.clone(), v.on_key.clone()?, session))
        });
        let Some((script, function, session)) = found else {
            return false;
        };
        self.with_ctx(&script, session.as_ref(), Some(size), |ctx| {
            function.call((key, ctx))
        });
        true
    }

    /// Passes an event to the scripts listening for its kind (or `*`). The
    /// kind is the event's `kind` field, or `type` for core events.
    pub fn dispatch(&mut self, event: &impl Serialize, session: Option<&Session>) {
        if self.registry.borrow().handlers.is_empty() {
            return;
        }
        let value = match self.lua.to_value(event) {
            Ok(value) => value,
            Err(e) => return self.error("h7", &e),
        };
        let kind: String = value
            .as_table()
            .and_then(|t| {
                t.get::<Option<String>>("kind")
                    .ok()
                    .flatten()
                    .or_else(|| t.get("type").ok())
            })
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
            self.call(&script, &function, session, None, value.clone());
        }
    }

    /// Answers pick-list `ui_id` with the chosen index (from 0) or `None`.
    /// False if no pick-list waits under that id.
    pub fn reply(&mut self, ui_id: &str, value: Option<u64>) -> bool {
        let Some(pick) = self.registry.borrow_mut().picks.remove(ui_id) else {
            return false;
        };
        let index = value.map(|i| i + 1);
        self.call(
            &pick.script,
            &pick.function,
            pick.session.as_ref(),
            None,
            index,
        );
        true
    }

    /// What scripts showed since the last call, errors as `error` notices.
    pub fn take_output(&mut self) -> Vec<Ui> {
        std::mem::take(&mut self.registry.borrow_mut().output)
    }

    /// Calls a script's function with `(arg, ctx)`, reporting an error.
    fn call(
        &self,
        script: &str,
        function: &Function,
        session: Option<&Session>,
        size: Option<Size>,
        arg: impl mlua::IntoLua,
    ) {
        self.with_ctx(script, session, size, |ctx| function.call((arg, ctx)));
    }

    /// Runs `f` with a fresh `ctx`, reporting an error.
    fn with_ctx(
        &self,
        script: &str,
        session: Option<&Session>,
        size: Option<Size>,
        f: impl FnOnce(mlua::Table) -> mlua::Result<()>,
    ) {
        let result = api::context(&self.lua, &self.registry, script, session, size).and_then(f);
        if let Err(e) = result {
            self.error(script, &e);
        }
    }

    fn error(&self, script: &str, error: &mlua::Error) {
        let text = error.to_string();
        let first = text.lines().next().unwrap_or_default();
        self.registry.borrow_mut().show(UiPiece::Notice {
            text: format!("script {script}: {first}"),
            level: Level::Error,
        });
    }
}

const BUILTIN: &str = "builtin.luau";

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
