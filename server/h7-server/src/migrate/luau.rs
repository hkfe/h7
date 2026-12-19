//! One v1 Luau file rewritten for API v2: the mechanical part of §20.2,
//! with `-- TODO(migrate): ...` above what needs a person.
//!
//! The file is parsed with full-moon (Luau), and the rewrite is a list of
//! text edits at the parsed positions, so comments and layout stay. The
//! result is parsed again: code that does not parse is an error, never
//! written.

use std::collections::{BTreeMap, BTreeSet};

use full_moon::LuaVersion;

use super::scan::{Arg, ArgKind, CallArgs, Chain, Next, Scan, scan};

/// What the rewrite needs to know about the plugin.
#[derive(Debug, Default)]
pub struct Plugin {
    pub name: String,
    /// Its other modules, by name (`prices` for `prices.luau`).
    pub modules: BTreeSet<String>,
    /// Its declared settings and their types (`bool`, `int`, ...).
    pub settings: BTreeMap<String, String>,
}

/// What the rewrite found that the manifest must declare.
#[derive(Debug, Default)]
pub struct Found {
    /// Services by their key (`sessions`), as `h7:GetService` names them.
    pub services: BTreeSet<&'static str>,
    /// `/name` -> description.
    pub commands: BTreeMap<String, String>,
    /// Action slug -> (keys, description).
    pub keys: BTreeMap<String, (String, String)>,
    /// Other plugins it requires.
    pub dependencies: BTreeSet<String>,
    /// It used `h7.store`.
    pub store: bool,
    /// `--! permissions:` and `--! run:` header values.
    pub permissions: Vec<String>,
    pub programs: Vec<String>,
}

pub const TODO: &str = "TODO(migrate):";

/// Services in the bundle's order (apis.toml), with their global names.
pub const SERVICES: &[(&str, &str)] = &[
    ("ui", "UI"),
    ("input", "Input"),
    ("theme", "Theme"),
    ("sessions", "Sessions"),
    ("chat", "Chat"),
    ("settings", "Settings"),
    ("storage", "Storage"),
    ("net", "Net"),
    ("exec", "Exec"),
    ("fs", "Fs"),
    ("secrets", "Secrets"),
    ("notify", "Notify"),
    ("presence", "Presence"),
    ("clipboard", "Clipboard"),
    ("plugins", "Plugins"),
    ("tasks", "Tasks"),
    ("log", "Log"),
    ("agents", "Agents"),
    ("approvals", "Approvals"),
    ("history", "History"),
    ("model", "Model"),
];

fn key_of(global: &str) -> &'static str {
    SERVICES
        .iter()
        .find(|(_, g)| *g == global)
        .map_or("", |(k, _)| *k)
}

/// A v1 event kind -> the v2 signal, `Service.Signal`. Each of these
/// signals passes the session first.
fn signal(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "opened" | "session_opened" => ("Sessions", "Opened"),
        "closed" | "session_closed" => ("Sessions", "Closed"),
        "user" => ("Sessions", "UserSent"),
        "turn_ended" => ("Sessions", "TurnEnded"),
        "tool_call" => ("Sessions", "ToolCalled"),
        "tool_result" => ("Sessions", "ToolFinished"),
        "text" => ("Sessions", "TextFinished"),
        "thinking" => ("Sessions", "ThinkingFinished"),
        "notice" => ("Sessions", "Notice"),
        "ended" => ("Sessions", "Ended"),
        "background_ended" => ("Agents", "BackgroundEnded"),
        _ => return None,
    })
}

/// Calls that only change their name: v1 path -> (service, method).
fn renamed(path: &str) -> Option<(&'static str, &'static str)> {
    Some(match path {
        "after" => ("Tasks", "Delay"),
        "every" => ("Tasks", "Every"),
        "spawn" => ("Tasks", "Spawn"),
        "now_ms" => ("Tasks", "Now"),
        "fs.join" => ("Fs", "Join"),
        "fs.read" => ("Fs", "Read"),
        "fs.exists" => ("Fs", "Exists"),
        "fs.parent" => ("Fs", "Parent"),
        _ => return None,
    })
}

/// Calls whose arguments or results changed shape: v1 path -> (service,
/// method, what to check).
fn reshaped(path: &str) -> Option<(&'static str, &'static str, &'static str)> {
    const FUTURE: &str =
        "takes one spec table and returns a Future (add :Await()): check the fields";
    Some(match path {
        "run" => ("Exec", "Run", FUTURE),
        "complete" => ("Model", "Complete", FUTURE),
        "agents.start" => ("Agents", "Start", FUTURE),
        "os.notify" => ("Notify", "Send", "takes a Note table: check the fields"),
        "http.get" => ("Net", "Get", FUTURE),
        "http.post" => ("Net", "Post", FUTURE),
        "http.request" => ("Net", "Request", FUTURE),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// An `h7.on` handler: `session` is the thread.
    Event,
    /// A command or key handler: `inv` is the Invocation.
    Invocation,
}

/// A handler the rewrite changed the parameters of.
#[derive(Debug)]
struct Scope {
    body: (usize, usize),
    kind: Kind,
    /// The v1 `ctx` parameter's name.
    ctx: Option<String>,
    /// A command's v1 `args` parameter's name.
    args: Option<String>,
}

#[derive(Debug)]
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

struct Rewrite<'a> {
    src: &'a str,
    plugin: &'a Plugin,
    edits: Vec<Edit>,
    /// (line start, text).
    todos: BTreeSet<(usize, String)>,
    scopes: Vec<Scope>,
    found: Found,
}

/// Rewrites one file. The error says why the source or the result does
/// not parse.
pub fn rewrite(src: &str, plugin: &Plugin) -> Result<(String, Found), String> {
    let ast = parse(src)?;
    let scan = scan(&ast);
    let mut r = Rewrite {
        src,
        plugin,
        edits: Vec::new(),
        todos: BTreeSet::new(),
        scopes: Vec::new(),
        found: Found::default(),
    };
    r.run(&scan);
    let out = r.finish();
    parse(&out).map_err(|e| format!("the migrated code does not parse: {e}"))?;
    Ok((out, r.found))
}

/// Parses Luau; the first error, with its line.
pub fn parse(src: &str) -> Result<full_moon::ast::Ast, String> {
    let result = full_moon::parse_fallible(src, LuaVersion::luau());
    match result.errors().first() {
        Some(e) => Err(e.to_string()),
        None => Ok(result.into_ast()),
    }
}

impl Rewrite<'_> {
    fn text(&self, start: usize, end: usize) -> &str {
        self.src.get(start..end).unwrap_or("")
    }

    fn edit(&mut self, start: usize, end: usize, text: impl Into<String>) {
        self.edits.push(Edit {
            start,
            end,
            text: text.into(),
        });
    }

    fn todo(&mut self, at: usize, text: impl Into<String>) {
        let src = self.src;
        let line = src[..at.min(src.len())].rfind('\n').map_or(0, |i| i + 1);
        self.todos.insert((line, text.into()));
    }

    fn use_service(&mut self, global: &str) {
        self.found.services.insert(key_of(global));
    }

    fn run(&mut self, scan: &Scan) {
        self.header();
        // Handlers first: they open the scopes the `ctx` rules need.
        for chain in &scan.chains {
            if chain.head == "h7" {
                self.h7(chain);
            }
        }
        for chain in &scan.chains {
            if chain.head != "h7" {
                self.in_scope(chain);
            }
        }
        for name in &scan.names {
            self.bare(name.start, name.end, &name.name);
        }
        for (at, text) in &scan.strings {
            if is_colour(text) {
                self.todo(*at, format!("raw colour \"{text}\": use a Theme token"));
            }
        }
    }

    /// `--! permissions: a, b` and `--! run: x` go to the manifest; the
    /// file starts with `--!strict`.
    fn header(&mut self) {
        let src = self.src;
        let mut at = 0;
        let mut strict = false;
        for line in src.split_inclusive('\n') {
            let trimmed = line.trim();
            let Some(directive) = trimmed.strip_prefix("--!") else {
                break;
            };
            let directive = directive.trim();
            let list = |s: &str| -> Vec<String> {
                s.split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            };
            if let Some(rest) = directive.strip_prefix("permissions:") {
                self.found.permissions.extend(list(rest));
                self.edit(at, at + line.len(), "");
            } else if let Some(rest) = directive.strip_prefix("run:") {
                self.found.programs.extend(list(rest));
                self.edit(at, at + line.len(), "");
            } else if directive == "strict" {
                strict = true;
            }
            at += line.len();
        }
        if !strict {
            self.edit(0, 0, "--!strict\n");
        }
    }

    fn h7(&mut self, chain: &Chain) {
        let path = chain
            .fields
            .iter()
            .map(|f| f.0.as_str())
            .collect::<Vec<_>>()
            .join(".");
        let call = match &chain.next {
            Next::Call(call) => Some(call),
            _ => None,
        };
        // From `h7` to the end of the last field: what a rename replaces.
        let callee_end = chain.fields.last().map_or(chain.head_end, |f| f.1);
        match (path.as_str(), call) {
            ("on", Some(call)) => self.on(chain, call),
            ("command", Some(call)) => self.command(chain, call),
            ("key", Some(call)) => self.key(chain, call),
            ("config", Some(call)) => self.config(chain, call),
            ("require", Some(call)) => self.require(chain, call),
            ("about", Some(_)) => self.edit(chain.start, callee_end, "h7:About"),
            (p, Some(_)) if renamed(p).is_some() => {
                let (service, method) = renamed(p).unwrap_or_default();
                self.use_service(service);
                self.edit(chain.start, callee_end, format!("{service}:{method}"));
            }
            (p, Some(_)) if reshaped(p).is_some() => {
                let (service, method, why) = reshaped(p).unwrap_or_default();
                self.use_service(service);
                self.edit(chain.start, callee_end, format!("{service}:{method}"));
                self.todo(chain.start, format!("{service}:{method} {why}"));
            }
            // Passed as a value, as in `pcall(h7.complete, spec, fn)`.
            (p, None) if renamed(p).is_some() || reshaped(p).is_some() => {
                let (service, method) = renamed(p)
                    .or_else(|| reshaped(p).map(|(s, m, _)| (s, m)))
                    .unwrap_or_default();
                self.use_service(service);
                self.todo(
                    chain.start,
                    format!("h7.{p} passed as a value: call {service}:{method} instead"),
                );
            }
            (p, Some(_)) if p.starts_with("store.") => self.store(chain, p, callee_end),
            (p, None) if p.starts_with("settings.") && chain.fields.len() == 2 => {
                let key = chain.fields[1].0.clone();
                self.setting(chain.start, callee_end, &key);
            }
            (p, _) if p.starts_with("presence.") => {
                self.use_service("Presence");
                self.todo(
                    chain.start,
                    "h7.presence is Presence:Connect{Provider = \"discord\"} in v2: set and clear through its connection",
                );
            }
            ("on", None) => self.todo(
                chain.start,
                "h7.on passed as a value: connect v2 signals instead",
            ),
            ("", _) => {}
            (p, _) => self.todo(
                chain.start,
                format!("h7.{p} has no mechanical v2 equivalent: see the v2 API reference"),
            ),
        }
    }

    /// `h7.on("turn_ended", function(event, ctx) ... end)` ->
    /// `Sessions.TurnEnded:Connect(function(session, event) ... end)`.
    fn on(&mut self, chain: &Chain, call: &CallArgs) {
        let kind = match call.args.first().map(|a| &a.kind) {
            Some(ArgKind::Str(kind)) if call.args.len() == 2 => kind.clone(),
            _ => {
                self.todo(
                    chain.start,
                    "h7.on with a computed event: connect each v2 signal by hand",
                );
                return;
            }
        };
        if kind == "*" {
            self.todo(
                chain.start,
                "h7.on(\"*\"): v2 has no wildcard; pick signals or bind values",
            );
            return;
        }
        let Some((service, name)) = signal(&kind) else {
            self.todo(
                chain.start,
                format!("no v2 signal is the v1 event \"{kind}\": bind a value (Session.State, Agents:For) or pick a signal"),
            );
            return;
        };
        self.use_service(service);
        let handler = &call.args[1];
        self.edit(
            chain.start,
            handler.start,
            format!("{service}.{name}:Connect("),
        );
        match &handler.kind {
            ArgKind::Func(f) => {
                let event = f.params.first().filter(|p| *p != "_" && *p != "...");
                let params = match event {
                    Some(event) => {
                        self.todo(
                            handler.start,
                            format!("{service}.{name} passes (session, ...): check the fields used on `{event}`"),
                        );
                        format!("(session, {event})")
                    }
                    None => "(session)".to_string(),
                };
                self.edit(f.params_open, f.params_close + 1, params);
                self.scopes.push(Scope {
                    body: f.body,
                    kind: Kind::Event,
                    ctx: f.params.get(1).cloned(),
                    args: None,
                });
            }
            _ => self.todo(
                handler.start,
                format!(
                    "{service}.{name} passes (session, ...), not (event, ctx): update the handler"
                ),
            ),
        }
    }

    /// `h7.command(name, desc, function(args, ctx) ... end)` ->
    /// `Input:Command({ Name = name, Description = desc, Run = function(inv) ... end })`.
    fn command(&mut self, chain: &Chain, call: &CallArgs) {
        let [name, desc, run] = call.args.as_slice() else {
            self.todo(
                chain.start,
                "h7.command: rewrite as Input:Command{Name, Description, Run}",
            );
            return;
        };
        self.use_service("Input");
        if let ArgKind::Str(command) = &name.kind {
            let description = match &desc.kind {
                ArgKind::Str(d) => d.clone(),
                _ => String::new(),
            };
            self.found.commands.insert(command.clone(), description);
        } else {
            self.todo(
                chain.start,
                "a computed command name: declare it under [commands] in plugin.toml",
            );
        }
        let head = format!(
            "Input:Command({{ Name = {}, Description = {}, Run = ",
            self.text(name.start, name.end),
            self.text(desc.start, desc.end)
        );
        self.handler(chain, call, run, head, 1);
    }

    /// `h7.key("ctrl+b", "threads", fn)` ->
    /// `Input:Map({ Action = "threads", Keys = "ctrl+b", Desc = "threads", Run = fn })`.
    fn key(&mut self, chain: &Chain, call: &CallArgs) {
        let [keys, desc, run] = call.args.as_slice() else {
            self.todo(
                chain.start,
                "h7.key: rewrite as Input:Map{Action, Keys, Desc, Run}",
            );
            return;
        };
        let (ArgKind::Str(k), ArgKind::Str(d)) = (&keys.kind, &desc.kind) else {
            self.todo(
                chain.start,
                "h7.key with computed keys: rewrite as Input:Map and declare [keys.<action>]",
            );
            return;
        };
        if k == "idle" {
            self.todo(
                chain.start,
                "the v1 \"idle\" key is Input:Idle{AfterMs, Run} in v2",
            );
            return;
        }
        self.use_service("Input");
        let action = slug(d).unwrap_or_else(|| slug(k).unwrap_or_else(|| "action".into()));
        self.found
            .keys
            .insert(action.clone(), (k.clone(), d.clone()));
        let head = format!(
            "Input:Map({{ Action = \"{action}\", Keys = {}, Desc = {}, Run = ",
            self.text(keys.start, keys.end),
            self.text(desc.start, desc.end)
        );
        self.handler(chain, call, run, head, 0);
    }

    /// A command's or key's handler gets an Invocation: `inv`. `ctx` was
    /// the v1 parameter at `ctx_at`; a command's `args` was the first.
    fn handler(&mut self, chain: &Chain, call: &CallArgs, run: &Arg, head: String, ctx_at: usize) {
        self.edit(chain.start, run.start, head);
        self.edit(call.close, call.close + 1, " })");
        match &run.kind {
            ArgKind::Func(f) => {
                self.edit(f.params_open, f.params_close + 1, "(inv)");
                let named = |i: usize| {
                    f.params
                        .get(i)
                        .filter(|p| *p != "_" && *p != "...")
                        .cloned()
                };
                self.scopes.push(Scope {
                    body: f.body,
                    kind: Kind::Invocation,
                    ctx: named(ctx_at),
                    args: if ctx_at == 1 { named(0) } else { None },
                });
            }
            _ => self.todo(
                run.start,
                "the handler gets an Invocation (inv) in v2, not (args, ctx): update it",
            ),
        }
    }

    /// `h7.config("plugins.<me>.x")` -> `Settings:<Type>("x"):Get()`.
    fn config(&mut self, chain: &Chain, call: &CallArgs) {
        let key = match call.args.as_slice() {
            [
                Arg {
                    kind: ArgKind::Str(key),
                    ..
                },
            ] => key.clone(),
            _ => {
                self.todo(
                    chain.start,
                    "h7.config with a computed key: use Settings getters",
                );
                return;
            }
        };
        let me = &self.plugin.name;
        let own = key
            .strip_prefix(&format!("plugins.{me}."))
            .or_else(|| key.strip_prefix(&format!("{me}.")));
        match own {
            Some(own) if !own.contains('.') => self.setting(chain.start, chain.end, own),
            _ => self.todo(
                chain.start,
                format!("h7.config(\"{key}\") reads a key that is not this plugin's: v2 plugins read only their own settings"),
            ),
        }
    }

    /// A read of this plugin's setting `key`, from `start` to `end`.
    fn setting(&mut self, start: usize, end: usize, key: &str) {
        let getter = match self.plugin.settings.get(key).map(String::as_str) {
            Some("bool") => "Bool",
            Some("int" | "float" | "number") => "Number",
            Some("list") => "List",
            Some(_) => "String",
            None => {
                self.todo(
                    start,
                    format!("setting \"{key}\" is not declared: add it under [settings.{key}]"),
                );
                return;
            }
        };
        self.use_service("Settings");
        self.edit(start, end, format!("Settings:{getter}(\"{key}\"):Get()"));
    }

    /// `h7.require("me/x")` -> `require("./x")`; another plugin's ->
    /// `Plugins:Get("other")` and a dependency.
    fn require(&mut self, chain: &Chain, call: &CallArgs) {
        let name = match call.args.as_slice() {
            [
                Arg {
                    kind: ArgKind::Str(name),
                    ..
                },
            ] => name.clone(),
            _ => {
                self.todo(
                    chain.start,
                    "h7.require with a computed name: use require(\"./x\") or Plugins:Get",
                );
                return;
            }
        };
        let me = &self.plugin.name;
        let module = name
            .strip_prefix(&format!("{me}/"))
            .unwrap_or(&name)
            .to_string();
        if self.plugin.modules.contains(&module) {
            self.edit(chain.start, chain.end, format!("require(\"./{module}\")"));
        } else if !name.contains('/') {
            self.use_service("Plugins");
            self.found.dependencies.insert(name.clone());
            self.edit(chain.start, chain.end, format!("Plugins:Get(\"{name}\")"));
        } else {
            self.todo(
                chain.start,
                format!("h7.require(\"{name}\"): no such module"),
            );
        }
    }

    /// `h7.store.get(k)` -> `defaultStore:Get(k)`.
    fn store(&mut self, chain: &Chain, path: &str, callee_end: usize) {
        let method = match path {
            "store.get" => "Get",
            "store.set" => "Set",
            "store.delete" => "Delete",
            "store.keys" => "Keys",
            _ => {
                self.todo(
                    chain.start,
                    format!("h7.{path}: see Storage in the v2 API reference"),
                );
                return;
            }
        };
        self.use_service("Storage");
        self.found.store = true;
        self.edit(chain.start, callee_end, format!("defaultStore:{method}"));
    }

    /// The innermost rewritten handler around `at`.
    fn scope(&self, at: usize) -> Option<&Scope> {
        self.scopes
            .iter()
            .filter(|s| s.body.0 <= at && at < s.body.1)
            .min_by_key(|s| s.body.1 - s.body.0)
    }

    /// `ctx.x` and `args` inside a rewritten handler; `ctx.x` anywhere else.
    fn in_scope(&mut self, chain: &Chain) {
        let scope = self
            .scope(chain.start)
            .map(|s| (s.kind, s.ctx.clone(), s.args.clone()));
        if let Some((_, _, Some(args))) = &scope
            && *args == chain.head
        {
            self.edit(chain.start, chain.head_end, "inv.Args");
            return;
        }
        let in_handler = matches!(&scope, Some((_, Some(ctx), _)) if *ctx == chain.head);
        if !in_handler {
            if chain.head == "ctx" && !chain.fields.is_empty() {
                let field = &chain.fields[0].0;
                self.todo(
                    chain.start,
                    format!("ctx.{field}: there is no ctx in v2; {}", ctx_hint(field)),
                );
            }
            return;
        }
        let kind = scope.map_or(Kind::Event, |s| s.0);
        let Some((field, field_end)) = chain.fields.first().cloned() else {
            return;
        };
        match (field.as_str(), kind, &chain.next) {
            ("session", Kind::Event, _) => self.edit(chain.start, field_end, "session"),
            ("session", Kind::Invocation, _) => self.edit(chain.start, field_end, "inv.Session"),
            ("window", Kind::Invocation, _) => self.edit(chain.start, field_end, "inv.Window"),
            ("notify", _, Next::Call(call)) if chain.fields.len() == 1 => {
                self.use_service("UI");
                let (method, target) = match kind {
                    Kind::Event => ("Notice", "session"),
                    Kind::Invocation => ("Toast", "inv.Window"),
                };
                let sep = if call.args.is_empty() { "" } else { ", " };
                self.edit(
                    chain.start,
                    call.open + 1,
                    format!("UI:{method}({target}{sep}"),
                );
            }
            ("action", Kind::Invocation, Next::Call(call)) if chain.fields.len() == 1 => {
                match call.args.as_slice() {
                    [
                        Arg {
                            kind: ArgKind::Str(action),
                            ..
                        },
                        id,
                    ] if action == "open_session" => {
                        self.use_service("Sessions");
                        let id = self.text(id.start, id.end).to_string();
                        self.edit(
                            chain.start,
                            chain.end,
                            format!("inv.Window:OpenSession(Sessions:Get({id}))"),
                        );
                    }
                    _ => self.todo(
                        chain.start,
                        "ctx.action: see Windows and Window in the v2 API reference",
                    ),
                }
            }
            _ => self.todo(chain.start, format!("ctx.{field}: {}", ctx_hint(&field))),
        }
    }

    /// A bare name: a command's `args`, or a handler's `ctx` passed on.
    fn bare(&mut self, start: usize, end: usize, name: &str) {
        let Some((args, ctx, kind)) = self
            .scope(start)
            .map(|s| (s.args.clone(), s.ctx.clone(), s.kind))
        else {
            return;
        };
        if args.as_deref() == Some(name) {
            self.edit(start, end, "inv.Args");
        } else if ctx.as_deref() == Some(name) {
            match kind {
                Kind::Invocation => self.edit(start, end, "inv"),
                Kind::Event => self.todo(
                    start,
                    format!("`{name}` (the v1 ctx) is gone: pass `session` instead"),
                ),
            }
        }
    }

    /// The edits applied, the TODOs above their lines, and the services
    /// each fetched once at the top.
    fn finish(&mut self) -> String {
        let mut edits = std::mem::take(&mut self.edits);
        let top = self.top();
        let mut block = String::new();
        for (key, global) in SERVICES {
            if self.found.services.contains(key) {
                block.push_str(&format!("local {global} = h7:GetService(\"{global}\")\n"));
            }
        }
        if self.found.store {
            block.push_str(&format!(
                "-- {TODO} v1 h7.store is one global store here: split it into typed stores or records\n\
                 local defaultStore = Storage:GetStore(\"default\")\n"
            ));
        }
        if !block.is_empty() {
            block.push('\n');
            edits.push(Edit {
                start: top,
                end: top,
                text: block,
            });
        }
        // After the services: a TODO stays right above its own line.
        for (line, text) in &self.todos {
            let indent: String = self.src[*line..]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            edits.push(Edit {
                start: *line,
                end: *line,
                text: format!("{indent}-- {TODO} {text}\n"),
            });
        }
        // Inserts before replacements at the same place; an edit inside one
        // already taken is dropped, the outer one wins.
        edits.sort_by_key(|e| (e.start, e.end != e.start, std::cmp::Reverse(e.end)));
        let mut out = String::with_capacity(self.src.len() + 1024);
        let mut at = 0;
        for e in edits {
            if e.start < at {
                continue;
            }
            out.push_str(&self.src[at..e.start]);
            out.push_str(&e.text);
            at = e.end;
        }
        out.push_str(&self.src[at..]);
        out
    }

    /// Where the services go: after the opening comments and blank lines.
    fn top(&self) -> usize {
        let mut at = 0;
        for line in self.src.split_inclusive('\n') {
            let trimmed = line.trim();
            if !(trimmed.is_empty() || trimmed.starts_with("--")) || trimmed.starts_with("--[[") {
                break;
            }
            at += line.len();
        }
        at
    }
}

fn ctx_hint(field: &str) -> &'static str {
    match field {
        "status" => {
            "make a UI:Segment{Bar = \"status\" (or \"top\"), Render = ...} with UI.Text spans and bind values"
        }
        "list" | "popup" | "screen" | "pick" | "row" | "close" | "size" => {
            "rebuild it as a UI:Float or UI:Screen with UI.Table, columns copied over"
        }
        "label" => "use a label decoration",
        "notify" => "UI:Toast(window, ...) or UI:Notice(session, ...)",
        "session" => "use the session the signal or Invocation passes",
        "window" => "use inv.Window",
        _ => "see the v2 API reference",
    }
}

fn is_colour(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// `"Show the plan"` -> `show_the_plan`; None when nothing is left.
pub fn slug(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(4)
        .map(str::to_ascii_lowercase)
        .collect();
    (!words.is_empty()).then(|| words.join("_"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn plugin() -> Plugin {
        Plugin {
            name: "demo".into(),
            modules: ["util".to_string()].into(),
            settings: [("every".to_string(), "int".to_string())].into(),
        }
    }

    fn run(src: &str) -> (String, Found) {
        rewrite(src, &plugin()).unwrap()
    }

    #[test]
    fn a_turn_handler_connects_to_the_signal_and_gets_the_session() {
        let (out, found) =
            run("-- demo\nh7.on(\"turn_ended\", function(_, ctx)\n  print(ctx.session.id)\nend)\n");
        assert_eq!(
            out,
            "--!strict\n-- demo\nlocal Sessions = h7:GetService(\"Sessions\")\n\n\
             Sessions.TurnEnded:Connect(function(session)\n  print(session.id)\nend)\n"
        );
        assert!(found.services.contains("sessions"));
    }

    #[test]
    fn a_command_becomes_input_command_with_inv() {
        let (out, found) = run(
            "h7.command(\"hi\", \"Say hi\", function(args, ctx)\n  ctx.notify(\"hi \" .. args)\nend)\n",
        );
        assert!(
            out.contains(
                "Input:Command({ Name = \"hi\", Description = \"Say hi\", Run = function(inv)\n  \
                 UI:Toast(inv.Window, \"hi \" .. inv.Args)\nend })"
            ),
            "{out}"
        );
        assert_eq!(found.commands.get("hi").map(String::as_str), Some("Say hi"));
        assert!(found.services.contains("ui") && found.services.contains("input"));
    }

    #[test]
    fn a_key_becomes_a_mapped_action() {
        let (out, found) =
            run("h7.key(\"ctrl+t\", \"plan\", function(ctx)\n  ctx.notify(\"x\")\nend)\n");
        assert!(out.contains(
            "Input:Map({ Action = \"plan\", Keys = \"ctrl+t\", Desc = \"plan\", Run = function(inv)"
        ));
        assert!(out.contains("UI:Toast(inv.Window, \"x\")"));
        assert_eq!(
            found.keys.get("plan"),
            Some(&("ctrl+t".to_string(), "plan".to_string()))
        );
    }

    #[test]
    fn renames_settings_requires_and_the_store() {
        let (out, found) = run(
            "local u = h7.require(\"demo/util\")\nlocal m = h7.require(\"motion\")\n\
             local n = h7.config(\"plugins.demo.every\")\nlocal t = h7.now_ms()\n\
             h7.store.set(\"k\", 1)\nlocal e = h7.settings.every\n",
        );
        assert!(out.contains("local u = require(\"./util\")"));
        assert!(out.contains("local m = Plugins:Get(\"motion\")"));
        assert!(out.contains("local n = Settings:Number(\"every\"):Get()"));
        assert!(out.contains("local e = Settings:Number(\"every\"):Get()"));
        assert!(out.contains("local t = Tasks:Now()"));
        assert!(out.contains("defaultStore:Set(\"k\", 1)"));
        assert!(out.contains("local defaultStore = Storage:GetStore(\"default\")"));
        assert!(found.dependencies.contains("motion"));
        assert!(found.store);
    }

    #[test]
    fn what_is_not_mechanical_gets_a_todo_above_its_line() {
        let (out, found) = run(
            "local function f()\n  h7.on(\"*\", f)\n  local c = \"#ff0000\"\n  h7.window()\n  pcall(h7.complete, {})\nend\n",
        );
        assert!(
            out.contains("  -- TODO(migrate): h7.on(\"*\"): v2 has no wildcard"),
            "{out}"
        );
        assert!(out.contains("  -- TODO(migrate): raw colour \"#ff0000\""));
        assert!(out.contains("  -- TODO(migrate): h7.window has no mechanical v2 equivalent"));
        assert!(out.contains(
            "  -- TODO(migrate): h7.complete passed as a value: call Model:Complete instead"
        ));
        assert!(found.services.contains("model"));
        assert_eq!(out.matches(TODO).count(), 4);
    }

    #[test]
    fn header_permissions_move_out_and_strict_goes_in() {
        let (out, found) = run("--! permissions: model, run\n--! run: gh\n-- hi\nlocal x = 1\n");
        assert_eq!(out, "--!strict\n-- hi\nlocal x = 1\n");
        assert_eq!(found.permissions, ["model", "run"]);
        assert_eq!(found.programs, ["gh"]);
    }

    #[test]
    fn code_that_does_not_parse_is_an_error() {
        assert!(rewrite("local x = ", &plugin()).is_err());
    }
}
