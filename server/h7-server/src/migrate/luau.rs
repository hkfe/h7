//! One v1 Luau file rewritten for API v2: the mechanical part of §20.2,
//! with `-- TODO(migrate): ...` above what needs a person.
//!
//! The file is parsed with full-moon (Luau), and the rewrite is a list of
//! text edits at the parsed positions, so comments and layout stay. The
//! result is parsed again: code that does not parse is an error, never
//! written.

use std::collections::{BTreeMap, BTreeSet};

use full_moon::LuaVersion;

use super::scan::{Arg, ArgKind, Binder, CallArgs, Chain, Next, Scan, TableField, scan};

/// A declared setting, as the rewrite reads it.
#[derive(Debug, Default, Clone)]
pub struct Setting {
    /// `bool`, `int`, `string`, ...
    pub kind: String,
    /// `secret = true`: kept in secrets.toml, read through Secrets.
    pub secret: bool,
    /// `optional = true`: nil while unset.
    pub optional: bool,
}

/// What the rewrite needs to know about the plugin.
#[derive(Debug, Default)]
pub struct Plugin {
    pub name: String,
    /// Its other modules, by name (`prices` for `prices.luau`).
    pub modules: BTreeSet<String>,
    /// Its declared settings.
    pub settings: BTreeMap<String, Setting>,
    /// Action ids the files rewritten before this one took.
    pub taken: BTreeSet<String>,
}

/// What the rewrite found that the manifest must declare.
#[derive(Debug, Default)]
pub struct Found {
    /// Services by their key (`sessions`), as `h7:GetService` names them.
    pub services: BTreeSet<&'static str>,
    /// Services the code needs declared (fetched or not), with the scopes
    /// it needs: `windows` with `drive` for `Window:OpenSession`.
    pub scopes: BTreeMap<&'static str, BTreeSet<&'static str>>,
    /// `/name` -> description.
    pub commands: BTreeMap<String, String>,
    /// Action slug -> (keys, description).
    pub keys: BTreeMap<String, (String, String)>,
    /// Other plugins it requires.
    pub dependencies: BTreeSet<String>,
    /// It used `h7.store`.
    pub store: bool,
    /// It used `h7.presence`.
    pub presence: bool,
    /// `--! permissions:` and `--! run:` header values.
    pub permissions: Vec<String>,
    pub programs: Vec<String>,
}

impl Found {
    /// Adds what another file found.
    pub fn merge(&mut self, other: Found) {
        self.services.extend(other.services);
        for (k, v) in other.scopes {
            self.scopes.entry(k).or_default().extend(v);
        }
        self.commands.extend(other.commands);
        self.keys.extend(other.keys);
        self.dependencies.extend(other.dependencies);
        self.store |= other.store;
        self.presence |= other.presence;
        self.permissions.extend(other.permissions);
        self.programs.extend(other.programs);
    }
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
    ("tools", "Tools"),
    ("prompt", "Prompt"),
    ("workspace", "Workspace"),
    ("git", "Git"),
    ("backends", "Backends"),
    ("windows", "Windows"),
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

/// The v1 spec fields of a call that took a callback, and their v2 names
/// (RunSpec, CompleteSpec, StartSpec); then the fields of its result.
fn spec_fields(path: &str) -> Option<(&'static [(&'static str, &'static str)], &'static str)> {
    Some(match path {
        "run" => (
            &[
                ("cmd", "Program"),
                ("args", "Args"),
                ("cwd", "Cwd"),
                ("input", "Input"),
                ("timeout", "TimeoutMs"),
                ("env", "Env"),
            ],
            "Code, Stdout, Stderr",
        ),
        "complete" => (
            &[
                ("prompt", "Prompt"),
                ("system", "System"),
                ("model", "Model"),
                ("backend", "Backend"),
                ("max_tokens", "MaxTokens"),
            ],
            "Text, Model",
        ),
        "agents.start" => (
            &[
                ("cwd", "Cwd"),
                ("prompt", "Prompt"),
                ("name", "Name"),
                ("model", "Model"),
                ("mode", "Mode"),
                ("backend", "Backend"),
            ],
            "the started Subagent",
        ),
        _ => return None,
    })
}

/// v1 span fields -> UI.Text props.
const SPAN_FIELDS: &[(&str, &str)] = &[
    ("text", "Text"),
    ("fg", "Color"),
    ("bg", "Bg"),
    ("bold", "Bold"),
    ("dim", "Dim"),
    ("italic", "Italic"),
    ("underline", "Underline"),
];

/// `h7.about()` fields -> About's.
const ABOUT_FIELDS: &[(&str, &str)] = &[
    ("version", "Version"),
    ("channel", "Channel"),
    ("os", "Os"),
    ("arch", "Arch"),
    ("home", "Home"),
];

/// The default theme's colour for each v2 Theme token (the TUI's
/// `clients/tui/src/ui/theme.ts`), for the nearest-token hint.
const TOKENS: &[(&str, u32)] = &[
    ("fg", 0xcccccc),
    ("t0", 0xececec),
    ("t0b", 0xf2f2f2),
    ("t2", 0x8c8c8c),
    ("t3", 0x5f5f5f),
    ("t4", 0x363636),
    ("hair", 0x262626),
    ("faint", 0x1f1f1f),
    ("cursor", 0xd0d0d0),
    ("accent", 0xff8f40),
    ("accent_dim", 0xa8602e),
    ("accent_deep", 0x5a3018),
    ("ok", 0xa3cf8a),
    ("warn", 0xffc48a),
    ("err", 0xef7a68),
    ("err_dim", 0xb0645a),
    ("user_bg", 0x2a1d13),
    ("user_fg", 0xfff4ea),
    ("assistant", 0xd2ccc6),
    ("strong", 0xf6f2ee),
    ("code", 0xffb27a),
    ("heading", 0xff9a52),
    ("code_str", 0xc9c48a),
    ("lnum", 0x4a4440),
    ("tool_text", 0xa8a29c),
    ("look", 0xe2bf8a),
    ("web", 0x8fc1b6),
    ("mcp", 0xd6a7d0),
    ("agent", 0xe7a87c),
    ("think", 0x9d8f84),
    ("think_txt", 0x857a72),
    ("add_bg", 0x15200f),
    ("del_bg", 0x2a1512),
    ("diff_txt", 0xd6d0ca),
    ("sel_bg", 0x2e2016),
    ("meter_off", 0x2e2a27),
    ("agent_band", 0x1b1511),
    ("agent_rail", 0x4a3526),
    ("head_bg", 0x3a2214),
    ("badge_fg", 0x1a0e06),
    ("gold", 0xffd08a),
    ("forge_2", 0xffa552),
    ("forge_3", 0xf47d30),
    ("forge_4", 0xc9561d),
    ("forge_light", 0xfff3dc),
];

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
    binders: &'a [Binder],
    edits: Vec<Edit>,
    /// (line start, text).
    todos: BTreeSet<(usize, String)>,
    scopes: Vec<Scope>,
    /// Status segments made so far, for their ids.
    segments: usize,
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
        binders: &scan.binders,
        edits: Vec::new(),
        todos: BTreeSet::new(),
        scopes: Vec::new(),
        segments: 0,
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

    /// The text of `start..end` on one line, cut when long: for TODOs.
    fn short(&self, start: usize, end: usize) -> String {
        let text = self.text(start, end).split_whitespace().collect::<Vec<_>>();
        let text = text.join(" ");
        if text.chars().count() > 60 {
            format!("{}...", text.chars().take(57).collect::<String>())
        } else {
            text
        }
    }

    fn edit(&mut self, start: usize, end: usize, text: impl Into<String>) {
        self.edits.push(Edit {
            start,
            end,
            text: text.into(),
        });
    }

    fn todo(&mut self, at: usize, text: impl Into<String>) {
        self.todos.insert((self.line_start(at), text.into()));
    }

    fn line_start(&self, at: usize) -> usize {
        let src = self.src;
        src[..at.min(src.len())].rfind('\n').map_or(0, |i| i + 1)
    }

    fn use_service(&mut self, global: &str) {
        let key = key_of(global);
        self.found.services.insert(key);
        self.found.scopes.entry(key).or_default();
    }

    /// The manifest must declare `service` with `scope`.
    fn need_scope(&mut self, service: &'static str, scope: &'static str) {
        self.found.scopes.entry(service).or_default().insert(scope);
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
            if let Some(token) = nearest_token(text) {
                self.todo(
                    *at,
                    format!("raw colour \"{text}\": use a Theme token (nearest: \"{token}\")"),
                );
            }
        }
    }

    /// `--! permissions: a, b` and `--! run: x` lines, anywhere, go to the
    /// manifest (split on commas and spaces, as v1 read them); the file
    /// starts with `--!strict`.
    fn header(&mut self) {
        let src = self.src;
        let mut at = 0;
        let mut strict = false;
        let mut leading = true;
        for line in src.split_inclusive('\n') {
            let trimmed = line.trim();
            let directive = trimmed.strip_prefix("--!").map(str::trim);
            let list = |s: &str| -> Vec<String> {
                s.split([',', ' '])
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            };
            match directive {
                Some(d) if d.starts_with("permissions:") => {
                    let rest = &d["permissions:".len()..];
                    self.found.permissions.extend(list(rest));
                    self.edit(at, at + line.len(), "");
                }
                Some(d) if d.starts_with("run:") => {
                    self.found.programs.extend(list(&d["run:".len()..]));
                    self.edit(at, at + line.len(), "");
                }
                Some("strict") if leading => strict = true,
                Some(_) => {}
                None => leading = false,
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
            ("about", Some(_)) => self.about(chain, callee_end),
            (p, Some(_)) if renamed(p).is_some() => {
                let (service, method) = renamed(p).unwrap_or_default();
                self.use_service(service);
                self.edit(chain.start, callee_end, format!("{service}:{method}"));
            }
            (p, Some(call)) if reshaped(p).is_some() => self.reshaped(chain, call, p, callee_end),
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
            (p, _) if p.starts_with("presence.") => self.presence(chain, p, call, callee_end),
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

    /// `h7.about().os` -> `h7:About().Os`.
    fn about(&mut self, chain: &Chain, callee_end: usize) {
        self.edit(chain.start, callee_end, "h7:About");
        match &chain.after {
            Some((field, start, end)) => {
                match ABOUT_FIELDS.iter().find(|(v1, _)| *v1 == field.as_str()) {
                    Some((_, v2)) => self.edit(*start, *end, *v2),
                    None => self.todo(
                        chain.start,
                        format!(
                            "h7:About() has no field \"{field}\" (Version, Channel, Os, Arch, Home)"
                        ),
                    ),
                }
            }
            None => self.todo(
                chain.start,
                "h7:About() fields are Version, Channel, Os, Arch and Home: rename the fields read",
            ),
        }
    }

    /// `h7.run(spec, fn)` -> `Exec:Run(spec):Then(fn)`, the spec's fields
    /// renamed; `h7.http.get(...)` -> `Net:Get(...)`.
    fn reshaped(&mut self, chain: &Chain, call: &CallArgs, path: &str, callee_end: usize) {
        let (service, method, why) = reshaped(path).unwrap_or_default();
        self.use_service(service);
        self.edit(chain.start, callee_end, format!("{service}:{method}"));
        let Some((fields, result)) = spec_fields(path) else {
            self.todo(chain.start, format!("{service}:{method} {why}"));
            return;
        };
        let mut left = Vec::new();
        match call.args.first().map(|a| &a.kind) {
            Some(ArgKind::Table(table)) => {
                for field in table {
                    let Some((name, start, end)) = &field.key else {
                        left.push(
                            if field.computed {
                                "[...]"
                            } else {
                                "a list item"
                            }
                            .to_string(),
                        );
                        continue;
                    };
                    match fields.iter().find(|(v1, _)| *v1 == name.as_str()) {
                        Some((v1, v2)) => {
                            self.edit(*start, *end, *v2);
                            let value = self.text(field.value.start, field.value.end);
                            if *v1 == "timeout" && value != "nil" {
                                // v1 counted seconds.
                                self.edit(field.value.start, field.value.start, "(");
                                self.edit(field.value.end, field.value.end, ") * 1000");
                            }
                        }
                        None => left.push(name.clone()),
                    }
                }
            }
            _ => left.push("a spec built elsewhere".into()),
        }
        let mut todo = match call.args.as_slice() {
            [spec, callback] => {
                self.edit(spec.end, callback.start, "):Then(");
                format!(
                    "{service}:{method} returns a Future: the :Then callback gets (result, err), not (result, ctx); check the result fields ({result})"
                )
            }
            _ => format!(
                "{service}:{method} returns a Future: add :Await() and check the result fields ({result})"
            ),
        };
        if !left.is_empty() {
            todo.push_str(&format!("; spec fields not renamed: {}", left.join(", ")));
        }
        self.todo(chain.start, todo);
    }

    /// `h7.presence.set(a)` -> `discordPresence:Set(a)`, on one Presence
    /// connection made at the top.
    fn presence(&mut self, chain: &Chain, path: &str, call: Option<&CallArgs>, callee_end: usize) {
        self.use_service("Presence");
        self.found.presence = true;
        match (path, call) {
            ("presence.set", Some(_)) => {
                self.edit(chain.start, callee_end, "discordPresence:Set");
                self.todo(
                    chain.start,
                    "discordPresence:Set takes an Activity: check the fields",
                );
            }
            ("presence.clear", Some(_)) => {
                self.edit(chain.start, callee_end, "discordPresence:Clear")
            }
            _ => self.todo(
                chain.start,
                format!("h7.{path}: use the Presence connection (discordPresence:Set, :Clear)"),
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
        let base = slug(d).unwrap_or_else(|| slug(k).unwrap_or_else(|| "action".into()));
        let mut action = base.clone();
        let mut n = 2;
        while self.found.keys.contains_key(&action) || self.plugin.taken.contains(&action) {
            action = format!("{base}_{n}");
            n += 1;
        }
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
        let Some(setting) = self.plugin.settings.get(key).cloned() else {
            self.todo(
                start,
                format!("setting \"{key}\" is not declared: add it under [settings.{key}]"),
            );
            return;
        };
        if setting.secret {
            self.use_service("Secrets");
            self.edit(start, end, format!("Secrets:Get(\"{key}\")"));
            self.todo(
                start,
                format!("\"{key}\" is a secret: Secrets:Get gives a handle (nil while unset) that only Net takes, as a header value"),
            );
            return;
        }
        let getter = match setting.kind.as_str() {
            "bool" => "Bool",
            "int" | "float" | "number" => "Number",
            "list" => "List",
            _ if setting.optional => "MaybeString",
            _ => "String",
        };
        self.use_service("Settings");
        self.edit(start, end, format!("Settings:{getter}(\"{key}\"):Get()"));
    }

    /// `h7.require("me/x")` -> `require("./x")`; another plugin's ->
    /// `Plugins:Get("other")` and a dependency. As in v1, a bare name is a
    /// plugin and a `.luau` suffix is dropped.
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
        let name = name.strip_suffix(".luau").unwrap_or(&name).to_string();
        let me = &self.plugin.name;
        if let Some(module) = name.strip_prefix(&format!("{me}/")) {
            if self.plugin.modules.contains(module) {
                self.edit(chain.start, chain.end, format!("require(\"./{module}\")"));
            } else {
                self.todo(
                    chain.start,
                    format!("h7.require(\"{name}\"): no such module"),
                );
            }
        } else if name.contains('/') {
            self.todo(
                chain.start,
                format!("h7.require(\"{name}\"): another plugin's module; v2 plugins share through Plugins:Get and exports"),
            );
        } else {
            self.use_service("Plugins");
            self.found.dependencies.insert(name.clone());
            self.edit(chain.start, chain.end, format!("Plugins:Get(\"{name}\")"));
        }
    }

    /// `h7.store.get(k)` -> `defaultStore:Get(k)`.
    fn store(&mut self, chain: &Chain, path: &str, callee_end: usize) {
        let method = match path {
            "store.get" => "Get",
            "store.set" => "Set",
            "store.delete" => "Remove",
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

    /// Whether `name` at `at` is bound again inside the handler `body`
    /// (an inner function's parameter, a `local`, a `for`), so it is not
    /// the handler's own.
    fn rebound(&self, name: &str, at: usize, body: (usize, usize)) -> bool {
        self.binders.iter().any(|b| {
            b.name == name
                && b.from <= at
                && at < b.to
                && b.from >= body.0
                && (b.from, b.to) != body
        })
    }

    /// The handler around `at`, with its `ctx` and `args` names unless an
    /// inner scope binds them again.
    fn handler_at(&self, at: usize, name: &str) -> Option<(Kind, Option<String>, Option<String>)> {
        let s = self.scope(at)?;
        if self.rebound(name, at, s.body) {
            return None;
        }
        Some((s.kind, s.ctx.clone(), s.args.clone()))
    }

    /// `ctx.x` and `args` inside a rewritten handler; `ctx.x` anywhere else.
    fn in_scope(&mut self, chain: &Chain) {
        let scope = self.handler_at(chain.start, &chain.head);
        if let Some((_, _, Some(args))) = &scope
            && *args == chain.head
        {
            self.edit(chain.start, chain.head_end, "inv.Args");
            return;
        }
        let in_handler = matches!(&scope, Some((_, Some(ctx), _)) if *ctx == chain.head);
        let Some((field, field_end)) = chain.fields.first().cloned() else {
            return;
        };
        // The UI calls are rewritten the same in a handler or out of one.
        if (in_handler || chain.head == "ctx")
            && chain.fields.len() == 1
            && let Next::Call(call) = &chain.next
            && matches!(field.as_str(), "status" | "list" | "popup" | "screen")
        {
            self.ui(chain, call, &field);
            return;
        }
        if !in_handler {
            if chain.head == "ctx" {
                self.todo(
                    chain.start,
                    format!("ctx.{field}: there is no ctx in v2; {}", ctx_hint(&field)),
                );
            }
            return;
        }
        let kind = scope.map_or(Kind::Event, |s| s.0);
        let target = match kind {
            Kind::Event => "session",
            Kind::Invocation => "inv.Session",
        };
        match (field.as_str(), kind, &chain.next) {
            ("session", _, Next::Method(method, call)) if chain.fields.len() == 1 => {
                match (method.as_str(), call) {
                    ("fork", Some(call)) => self.fork(chain, call, target),
                    _ => {
                        self.edit(chain.start, field_end, target);
                        self.todo(
                            chain.start,
                            format!("v2 Session has no :{method}: see Sessions and Chat in the v2 API reference"),
                        );
                    }
                }
            }
            ("session", _, _) => self.edit(chain.start, field_end, target),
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
                        self.need_scope("windows", "drive");
                        // Around the id, so edits inside it still apply.
                        self.edit(
                            chain.start,
                            id.start,
                            "inv.Window:OpenSession(Sessions:Get(",
                        );
                        self.edit(id.end, call.close + 1, "))");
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

    /// `ctx.session:fork(opts)` -> `Chat:Fork(session, opts):Await()`.
    fn fork(&mut self, chain: &Chain, call: &CallArgs, target: &str) {
        self.use_service("Chat");
        self.need_scope("chat", "write");
        let sep = if call.args.is_empty() { "" } else { ", " };
        self.edit(
            chain.start,
            call.open + 1,
            format!("Chat:Fork({target}{sep}"),
        );
        self.edit(call.close + 1, call.close + 1, ":Await()");
        let mut left = Vec::new();
        if let Some(Arg {
            kind: ArgKind::Table(table),
            ..
        }) = call.args.first()
        {
            left = self.rename_fields(table, &[("name", "Name"), ("at_entry", "AtEntry")]);
        }
        let mut todo = "Chat:Fork returns the new Session (nil and an error on failure): check how the result is used".to_string();
        if !left.is_empty() {
            todo.push_str(&format!("; fields not renamed: {}", left.join(", ")));
        }
        self.todo(chain.start, todo);
    }

    /// Renames the named fields of a table constructor; the names left.
    fn rename_fields(&mut self, table: &[TableField], names: &[(&str, &str)]) -> Vec<String> {
        let mut left = Vec::new();
        for field in table {
            match &field.key {
                Some((name, start, end)) => match names.iter().find(|(v1, _)| *v1 == name.as_str())
                {
                    Some((_, v2)) => self.edit(*start, *end, *v2),
                    None => left.push(name.clone()),
                },
                None => left.push("[...]".to_string()),
            }
        }
        left
    }

    /// `ctx.status(spans, _, { slot = "top" })` -> a `UI:Segment` that
    /// renders the spans as `UI.Text`; `ctx.list`, `ctx.popup` and
    /// `ctx.screen` -> a TODO with a `UI:Float` or `UI:Screen` skeleton.
    fn ui(&mut self, chain: &Chain, call: &CallArgs, what: &str) {
        let arg = |i: usize| call.args.get(i);
        let field = |i: usize, name: &str| match arg(i).map(|a| &a.kind) {
            Some(ArgKind::Table(table)) => table
                .iter()
                .find(|f| f.key.as_ref().is_some_and(|k| k.0 == name))
                .map(|f| (f.value.start, f.value.end)),
            _ => None,
        };
        let text_of =
            |r: Option<(usize, usize)>| r.map_or("...".to_string(), |(s, e)| self.short(s, e));
        let key = text_of(arg(0).map(|a| (a.start, a.end)));
        match what {
            "status" => self.status(chain, call),
            "list" => {
                let todo = format!(
                    "ctx.list: make it once as UI:Float({{ Id = {key}, Title = {}, Render = function(scope, win) return UI.Table({{ Columns = {}, Rows = {}, Empty = {}, Header = true }}) end }}) and :Open(win) it; check the columns' fields (Key, Title, Align)",
                    text_of(field(1, "title")),
                    text_of(field(1, "columns")),
                    text_of(field(1, "rows")),
                    text_of(field(1, "empty")),
                );
                self.todo(chain.start, todo);
            }
            "popup" => {
                let todo = format!(
                    "ctx.popup: make it once as UI:Float({{ Id = {key}, Title = {}, Width = {}, Render = function(scope, win) return UI.Column({{ Children = {} }}) end }}) and :Open(win) it; make the lines UI.Text",
                    text_of(field(1, "title")),
                    text_of(field(1, "width")),
                    text_of(field(1, "lines")),
                );
                self.todo(chain.start, todo);
            }
            _ => {
                let todo = format!(
                    "ctx.screen: make it once as UI:Screen({{ Id = {key}, Render = function(scope, win) return UI.Column({{ Children = {} }}) end }}) and :Open(win) it; make the lines UI.Text",
                    text_of(arg(1).map(|a| (a.start, a.end))),
                );
                self.todo(chain.start, todo);
            }
        }
    }

    fn status(&mut self, chain: &Chain, call: &CallArgs) {
        let Some(spans) = call.args.first() else {
            self.todo(chain.start, format!("ctx.status: {}", ctx_hint("status")));
            return;
        };
        self.use_service("UI");
        let mut bar = "status";
        if let Some(Arg {
            kind: ArgKind::Table(opts),
            ..
        }) = call.args.get(2)
            && let Some(slot) = opts
                .iter()
                .find(|f| f.key.as_ref().is_some_and(|k| k.0 == "slot"))
        {
            match &slot.value.kind {
                ArgKind::Str(s) if s == "top" => bar = "top",
                ArgKind::Str(_) => {}
                _ => self.todo(chain.start, "ctx.status with a computed slot: pick the Bar"),
            }
        }
        self.segments += 1;
        let id = match self.segments {
            1 => self.plugin.name.clone(),
            n => format!("{}-{n}", self.plugin.name),
        };
        self.edit(
            chain.start,
            spans.start,
            format!("UI:Segment({{ Id = \"{id}\", Bar = \"{bar}\", Render = function(scope, win) return "),
        );
        self.edit(spans.end, call.close + 1, " end })");
        let mut todo = "UI:Segment is made once and renders itself: move it out of the code that ran ctx.status, and bind the values it shows".to_string();
        if call
            .args
            .get(1)
            .is_some_and(|a| self.text(a.start, a.end) != "nil")
        {
            todo.push_str("; the style argument was dropped: put it on the UI.Text nodes");
        }
        match &spans.kind {
            ArgKind::Str(_) => {
                self.edit(spans.start, spans.start, "UI.Text({ Text = ");
                self.edit(spans.end, spans.end, " })");
            }
            ArgKind::Table(items) => {
                self.edit(spans.start, spans.start, "UI.Row({ Children = ");
                self.edit(spans.end, spans.end, " })");
                let mut left = false;
                for item in items {
                    if item.key.is_some() || item.computed {
                        left = true;
                        continue;
                    }
                    match &item.value.kind {
                        ArgKind::Str(_) => {
                            self.edit(item.value.start, item.value.start, "UI.Text({ Text = ");
                            self.edit(item.value.end, item.value.end, " })");
                        }
                        ArgKind::Table(span) => {
                            self.edit(item.value.start, item.value.start, "UI.Text(");
                            self.edit(item.value.end, item.value.end, ")");
                            left |= !self.rename_fields(span, SPAN_FIELDS).is_empty();
                        }
                        _ => left = true,
                    }
                }
                if left {
                    todo.push_str("; make the other spans UI.Text nodes");
                }
            }
            _ => {
                self.edit(spans.start, spans.start, "UI.Row({ Children = ");
                self.edit(spans.end, spans.end, " })");
                todo.push_str("; make the spans UI.Text nodes");
            }
        }
        self.todo(chain.start, todo);
    }

    /// A bare name: a command's `args`, or a handler's `ctx` passed on.
    fn bare(&mut self, start: usize, end: usize, name: &str) {
        let Some((kind, ctx, args)) = self.handler_at(start, name) else {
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
        // Inserts before replacements at the same place; an edit inside one
        // already taken cannot apply: it is dropped, with a TODO.
        edits.sort_by_key(|e| (e.start, e.end != e.start, std::cmp::Reverse(e.end)));
        let mut kept: Vec<Edit> = Vec::with_capacity(edits.len());
        let mut at = 0;
        for e in edits {
            let same = kept
                .last()
                .is_some_and(|k| (k.start, k.end, &k.text) == (e.start, e.end, &e.text));
            if same && e.start != e.end {
                continue;
            }
            if e.start < at {
                let outer = kept
                    .iter()
                    .rev()
                    .find(|k| k.start <= e.start && e.start < k.end);
                let line = outer.map_or(e.start, |k| k.start);
                let was = self.short(e.start, e.end.max(e.start));
                let text = if was.is_empty() {
                    format!(
                        "a rewrite here was skipped (it would write \"{}\"): finish it by hand",
                        e.text.trim()
                    )
                } else {
                    format!(
                        "\"{was}\" was not rewritten (v2: \"{}\"): finish it by hand",
                        e.text.trim()
                    )
                };
                self.todo(line, text);
                continue;
            }
            at = e.end;
            kept.push(e);
        }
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
        if self.found.presence {
            block.push_str(&format!(
                "-- {TODO} pass AppId when the plugin has its own Discord app (its client_id setting)\n\
                 local discordPresence = Presence:Connect({{ Provider = \"discord\" }})\n"
            ));
        }
        if !block.is_empty() {
            block.push('\n');
            kept.push(Edit {
                start: top,
                end: top,
                text: block,
            });
        }
        // After the services: a TODO stays right above its own line, or
        // above the edit its line is inside of.
        for (line, text) in &self.todos {
            let mut line = *line;
            while let Some(k) = kept.iter().find(|k| k.start < line && line < k.end) {
                line = self.line_start(k.start);
            }
            let indent: String = self.src[line..]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            kept.push(Edit {
                start: line,
                end: line,
                text: format!("{indent}-- {TODO} {text}\n"),
            });
        }
        kept.sort_by_key(|e| (e.start, e.end != e.start));
        let mut out = String::with_capacity(self.src.len() + 1024);
        let mut at = 0;
        for e in kept {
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

    /// Where the services go: after the opening comments and blank lines,
    /// before any block comment (`--[[`, `--[==[`).
    fn top(&self) -> usize {
        let mut at = 0;
        for line in self.src.split_inclusive('\n') {
            let trimmed = line.trim();
            if !(trimmed.is_empty() || trimmed.starts_with("--")) || long_bracket(trimmed) {
                break;
            }
            at += line.len();
        }
        at
    }
}

/// `--[[` or `--[=*[`: a block comment opens.
fn long_bracket(line: &str) -> bool {
    line.strip_prefix("--[")
        .is_some_and(|rest| rest.trim_start_matches('=').starts_with('['))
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

/// For a `"#rrggbb"` string, the Theme token nearest to it.
fn nearest_token(text: &str) -> Option<&'static str> {
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6)?;
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    let parts = |c: u32| [(c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff].map(i64::from);
    let want = parts(rgb);
    TOKENS
        .iter()
        .min_by_key(|(_, c)| {
            let have = parts(*c);
            (0..3).map(|i| (want[i] - have[i]).pow(2)).sum::<i64>()
        })
        .map(|(name, _)| *name)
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
        let setting = |kind: &str, secret: bool, optional: bool| Setting {
            kind: kind.into(),
            secret,
            optional,
        };
        Plugin {
            name: "demo".into(),
            modules: ["util".to_string()].into(),
            settings: [
                ("every".to_string(), setting("int", false, false)),
                ("token".to_string(), setting("string", true, false)),
                ("client_id".to_string(), setting("string", false, true)),
            ]
            .into(),
            taken: BTreeSet::new(),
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
    fn actions_with_the_same_slug_get_distinct_ids() {
        let mut p = plugin();
        p.taken.insert("open_the_thread_list".into());
        let (out, found) = rewrite(
            "h7.key(\"a\", \"Open the thread list now\", function() end)\n\
             h7.key(\"b\", \"Open the thread list later\", function() end)\n",
            &p,
        )
        .unwrap();
        assert!(out.contains("Action = \"open_the_thread_list_2\""), "{out}");
        assert!(out.contains("Action = \"open_the_thread_list_3\""), "{out}");
        assert_eq!(found.keys.len(), 2);
    }

    #[test]
    fn renames_settings_requires_and_the_store() {
        let (out, found) = run(
            "local u = h7.require(\"demo/util\")\nlocal m = h7.require(\"motion\")\n\
             local n = h7.config(\"plugins.demo.every\")\nlocal t = h7.now_ms()\n\
             h7.store.set(\"k\", 1)\nh7.store.delete(\"k\")\nlocal e = h7.settings.every\n",
        );
        assert!(out.contains("local u = require(\"./util\")"));
        assert!(out.contains("local m = Plugins:Get(\"motion\")"));
        assert!(out.contains("local n = Settings:Number(\"every\"):Get()"));
        assert!(out.contains("local e = Settings:Number(\"every\"):Get()"));
        assert!(out.contains("local t = Tasks:Now()"));
        assert!(out.contains("defaultStore:Set(\"k\", 1)"));
        assert!(out.contains("defaultStore:Remove(\"k\")"), "{out}");
        assert!(out.contains("local defaultStore = Storage:GetStore(\"default\")"));
        assert!(found.dependencies.contains("motion"));
        assert!(found.store);
    }

    #[test]
    fn requires_resolve_as_v1_did() {
        // A bare name is a plugin even when a module has that name; .luau
        // is dropped.
        let (out, found) = run(
            "local a = h7.require(\"util\")\nlocal b = h7.require(\"demo/util.luau\")\n\
             local c = h7.require(\"other/x\")\n",
        );
        assert!(out.contains("local a = Plugins:Get(\"util\")"), "{out}");
        assert!(out.contains("local b = require(\"./util\")"), "{out}");
        assert!(out.contains("TODO(migrate): h7.require(\"other/x\"): another plugin's module"));
        assert!(found.dependencies.contains("util"));
    }

    #[test]
    fn secret_and_optional_settings_use_their_getters() {
        let (out, found) =
            run("local t = h7.settings.token\nlocal id = h7.config(\"plugins.demo.client_id\")\n");
        assert!(out.contains("local t = Secrets:Get(\"token\")"), "{out}");
        assert!(out.contains("TODO(migrate): \"token\" is a secret"));
        assert!(out.contains("local id = Settings:MaybeString(\"client_id\"):Get()"));
        assert!(found.services.contains("secrets"));
    }

    #[test]
    fn about_fields_are_renamed() {
        let (out, _) = run(
            "local w = h7.about().os == \"windows\"\nlocal h = h7.about().home\nlocal a = h7.about()\n",
        );
        assert!(
            out.contains("local w = h7:About().Os == \"windows\""),
            "{out}"
        );
        assert!(out.contains("local h = h7:About().Home"));
        assert!(out.contains(
            "-- TODO(migrate): h7:About() fields are Version, Channel, Os, Arch and Home"
        ));
        assert_eq!(out.matches(TODO).count(), 1, "{out}");
    }

    #[test]
    fn fork_becomes_chat_fork_with_the_write_scope() {
        let (out, found) = run("h7.command(\"fork\", \"Fork\", function(args, ctx)\n  \
             local r = ctx.session:fork({ name = args })\nend)\n");
        assert!(
            out.contains("local r = Chat:Fork(inv.Session, { Name = inv.Args }):Await()"),
            "{out}"
        );
        assert!(out.contains("TODO(migrate): Chat:Fork returns the new Session"));
        assert!(found.services.contains("chat"));
        assert_eq!(found.scopes["chat"], BTreeSet::from(["write"]));
    }

    #[test]
    fn open_session_declares_windows_drive_and_keeps_inner_rewrites() {
        let (out, found) = run("h7.command(\"go\", \"Go\", function(args, ctx)\n  \
             ctx.action(\"open_session\", args or ctx.session)\nend)\n");
        assert!(
            out.contains("inv.Window:OpenSession(Sessions:Get(inv.Args or inv.Session))"),
            "{out}"
        );
        assert_eq!(found.scopes["windows"], BTreeSet::from(["drive"]));
        assert!(!found.services.contains("windows"));
        assert!(!out.contains(TODO), "{out}");
    }

    #[test]
    fn a_shadowing_ctx_or_args_is_not_the_handlers() {
        let (out, _) = run("h7.command(\"wt\", \"Worktrees\", function(args, ctx)\n  \
             show(function(ctx)\n    ctx.notify(\"x\")\n  end)\n  \
             for _, args in ipairs({}) do print(args) end\n  \
             local args = 1\n  print(args)\nend)\n");
        assert!(!out.contains("UI:Toast(inv.Window"), "{out}");
        assert!(out.contains("    ctx.notify(\"x\")"), "{out}");
        assert!(out.contains("TODO(migrate): ctx.notify: there is no ctx in v2"));
        assert!(!out.contains("inv.Args"), "{out}");
    }

    #[test]
    fn an_edit_that_cannot_apply_leaves_a_todo() {
        let p = plugin();
        let mut r = Rewrite {
            src: "local x = f(y)\n",
            plugin: &p,
            binders: &[],
            edits: Vec::new(),
            todos: BTreeSet::new(),
            scopes: Vec::new(),
            segments: 0,
            found: Found::default(),
        };
        r.edit(10, 14, "g(z)");
        r.edit(12, 13, "w");
        let out = r.finish();
        assert_eq!(
            out,
            "-- TODO(migrate): \"y\" was not rewritten (v2: \"w\"): finish it by hand\nlocal x = g(z)\n"
        );
    }

    #[test]
    fn exec_model_and_agents_specs_get_v2_fields_and_then() {
        let (out, _) = run(
            "h7.run({ cmd = \"gh\", args = a, timeout = 300, extra = 1 }, function(r, ctx) end)\n\
             local f = h7.complete({ model = m, prompt = p, max_tokens = 20 })\n\
             h7.agents.start({ cwd = c, prompt = p, name = n }, function(s) end)\n",
        );
        assert!(
            out.contains(
                "Exec:Run({ Program = \"gh\", Args = a, TimeoutMs = (300) * 1000, extra = 1 }):Then(function(r, ctx) end)"
            ),
            "{out}"
        );
        assert!(out.contains("spec fields not renamed: extra"));
        assert!(out.contains("Model:Complete({ Model = m, Prompt = p, MaxTokens = 20 })"));
        assert!(
            out.contains("Agents:Start({ Cwd = c, Prompt = p, Name = n }):Then(function(s) end)")
        );
    }

    #[test]
    fn presence_calls_use_one_connection() {
        let (out, found) = run("h7.presence.set({ details = \"x\" })\nh7.presence.clear()\n");
        assert!(
            out.contains("local discordPresence = Presence:Connect({ Provider = \"discord\" })")
        );
        assert!(out.contains("discordPresence:Set({ details = \"x\" })"));
        assert!(out.contains("discordPresence:Clear()"), "{out}");
        assert!(found.presence && found.services.contains("presence"));
    }

    #[test]
    fn status_becomes_a_segment_of_ui_text() {
        let (out, _) = run("h7.on(\"turn_ended\", function(e, ctx)\n  \
             ctx.status({ { text = \"a\", fg = \"t2\" }, \"b\" }, nil, { slot = \"top\" })\nend)\n");
        assert!(
            out.contains(
                "UI:Segment({ Id = \"demo\", Bar = \"top\", Render = function(scope, win) return \
                 UI.Row({ Children = { UI.Text({ Text = \"a\", Color = \"t2\" }), UI.Text({ Text = \"b\" }) } }) end })"
            ),
            "{out}"
        );
        assert!(out.contains("TODO(migrate): UI:Segment is made once"));
    }

    #[test]
    fn list_popup_and_screen_get_a_skeleton() {
        let (out, _) = run(
            "local function draw(ctx)\n  ctx.list(\"threads\", { title = \"threads\", columns = COLS, rows = rows })\n\
             ctx.screen(\"saver\", lines)\nend\n",
        );
        assert!(out.contains(
            "TODO(migrate): ctx.list: make it once as UI:Float({ Id = \"threads\", Title = \"threads\", \
             Render = function(scope, win) return UI.Table({ Columns = COLS, Rows = rows, Empty = ..., Header = true }) end })"
        ), "{out}");
        assert!(out.contains("ctx.screen: make it once as UI:Screen({ Id = \"saver\""));
    }

    #[test]
    fn what_is_not_mechanical_gets_a_todo_above_its_line() {
        let (out, found) = run(
            "local function f()\n  h7.on(\"*\", f)\n  local c = \"#a3cf8b\"\n  h7.window()\n  pcall(h7.complete, {})\nend\n",
        );
        assert!(
            out.contains("  -- TODO(migrate): h7.on(\"*\"): v2 has no wildcard"),
            "{out}"
        );
        assert!(
            out.contains(
                "  -- TODO(migrate): raw colour \"#a3cf8b\": use a Theme token (nearest: \"ok\")"
            ),
            "{out}"
        );
        assert!(out.contains("  -- TODO(migrate): h7.window has no mechanical v2 equivalent"));
        assert!(out.contains(
            "  -- TODO(migrate): h7.complete passed as a value: call Model:Complete instead"
        ));
        assert!(found.services.contains("model"));
        assert_eq!(out.matches(TODO).count(), 4);
    }

    #[test]
    fn header_permissions_move_out_and_strict_goes_in() {
        let (out, found) = run(
            "--! permissions: model, run\n--! run: gh git\n-- hi\nlocal x = 1\n--! permissions: agents\n",
        );
        assert_eq!(out, "--!strict\n-- hi\nlocal x = 1\n");
        assert_eq!(found.permissions, ["model", "run", "agents"]);
        assert_eq!(found.programs, ["gh", "git"]);
    }

    #[test]
    fn services_go_above_a_long_bracket_comment() {
        let (out, _) = run("-- a\n--[==[\nh7\n]==]\nlocal t = h7.now_ms()\n");
        assert!(
            out.starts_with("--!strict\n-- a\nlocal Tasks = h7:GetService(\"Tasks\")\n\n--[==["),
            "{out}"
        );
    }

    #[test]
    fn code_that_does_not_parse_is_an_error() {
        assert!(rewrite("local x = ", &plugin()).is_err());
    }
}
