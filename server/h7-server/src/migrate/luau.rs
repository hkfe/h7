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
    /// A list's item type (`string`, `bool`, `int`, ...).
    pub item: String,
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
    /// Status segments the files rewritten before this one made.
    pub segments: usize,
    /// The file being rewritten is `init.luau`: what it returns is what
    /// v1 handed to other plugins' `h7.require`.
    pub init: bool,
    /// The manifest provides interfaces (`[exports.provides]`):
    /// `init.luau` must call `Plugins:Export`.
    pub provides: bool,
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
    /// It reads files (`h7.fs.read`, `h7.fs.exists`): Fs needs read
    /// paths. Join and Parent check none.
    pub fs_reads: bool,
    /// `--! permissions:` and `--! run:` header values.
    pub permissions: Vec<String>,
    pub programs: Vec<String>,
    /// Status segments made in this file.
    pub segments: usize,
    /// `init.luau` returns a value: v1 shared it with other plugins.
    pub exports: bool,
    /// Lasting calls made (`Input:Idle`, `Theme:Register`...): v2
    /// refuses them while a lazy plugin loads (spec §7.3).
    pub lasting: BTreeSet<&'static str>,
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
        self.fs_reads |= other.fs_reads;
        self.permissions.extend(other.permissions);
        self.programs.extend(other.programs);
        self.segments += other.segments;
        self.exports |= other.exports;
        self.lasting.extend(other.lasting);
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

/// v1 `h7.run`'s timeout in seconds as v2's TimeoutMs: 60 s when nil,
/// zero, negative or not finite; at most 600 s.
fn timeout_ms(seconds: Option<f64>) -> u64 {
    match seconds {
        Some(s) if s.is_finite() && s > 0.0 => (s * 1000.0).round().min(600_000.0) as u64,
        _ => 60_000,
    }
}

/// A v1 event kind -> the v2 signal, `Service.Signal`. Each of these
/// signals passes the session first.
pub(super) fn signal(kind: &str) -> Option<(&'static str, &'static str)> {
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

/// The TODO for a v1 approval event: v2 has a signal for it, but one that
/// passes the PendingApproval, not the session first, so the handler is
/// rewritten by hand.
fn approval_signal(kind: &str) -> Option<String> {
    let (signal, which) = match kind {
        "approval_needed" => ("Approvals.Requested (Signal<PendingApproval>)", ""),
        "approval_resolved" => (
            "Approvals.Resolved (Signal<PendingApproval, \"allowed\" | \"denied\" | \"cancelled\">)",
            ", keep the \"allowed\" and \"denied\" outcomes",
        ),
        "approval_cancelled" => (
            "Approvals.Resolved (Signal<PendingApproval, \"allowed\" | \"denied\" | \"cancelled\">)",
            ", keep the \"cancelled\" outcome",
        ),
        _ => return None,
    };
    Some(format!(
        "the v1 event \"{kind}\" is {signal} in v2: connect it{which}, read event.session_id as approval.Session.Id and event.request_id as approval.Id, and declare approvals with scopes = [\"observe\"]"
    ))
}

/// What a v2 signal passes after the session (Sessions.d.luau,
/// Agents.d.luau): its types, in order.
fn signal_args(name: &str) -> &'static [&'static str] {
    match name {
        "Opened" | "Closed" => &[],
        "UserSent" => &["UserMessage"],
        "TurnEnded" | "BackgroundEnded" => &["TurnResult"],
        "ToolCalled" => &["ToolCall"],
        "ToolFinished" => &["ToolCall", "ToolResult"],
        "TextFinished" => &["TextBlock"],
        "ThinkingFinished" => &["ThinkingBlock"],
        "Notice" => &["SessionNotice"],
        "Ended" => &["string"],
        _ => &["any"],
    }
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
/// method).
fn reshaped(path: &str) -> Option<(&'static str, &'static str)> {
    Some(match path {
        "run" => ("Exec", "Run"),
        "complete" => ("Model", "Complete"),
        "agents.start" => ("Agents", "Start"),
        "os.notify" => ("Notify", "Send"),
        "http.get" => ("Net", "Get"),
        "http.post" => ("Net", "Post"),
        "http.request" => ("Net", "Request"),
        "approvals.on_request" => ("Approvals", "Narrow"),
        _ => return None,
    })
}

/// The scope a reshaped call needs, called or passed as a value.
fn reshaped_scope(path: &str) -> Option<(&'static str, &'static str)> {
    match path {
        "agents.start" => Some(("agents", "start")),
        "approvals.on_request" => Some(("approvals", "narrow")),
        _ => None,
    }
}

/// `h7.http.request{...}` fields -> Net's Request.
const REQUEST_FIELDS: &[(&str, &str)] = &[
    ("url", "Url"),
    ("method", "Method"),
    ("headers", "Headers"),
    ("body", "Body"),
    ("timeout_ms", "TimeoutMs"),
    ("max_bytes", "MaxBytes"),
];

/// `h7.os.notify{...}` fields -> Notify's Note.
const NOTE_FIELDS: &[(&str, &str)] = &[
    ("title", "Title"),
    ("body", "Body"),
    ("tag", "Tag"),
    ("urgency", "Urgency"),
];

/// `h7.presence.set{...}` fields -> Presence's Activity.
const ACTIVITY_FIELDS: &[(&str, &str)] = &[
    ("details", "Details"),
    ("state", "State"),
    ("start", "Start"),
    ("large_image", "LargeImage"),
    ("large_text", "LargeText"),
    ("small_image", "SmallImage"),
    ("small_text", "SmallText"),
];

/// `h7.motion{...}` fields -> Theme's MotionSpec.
const MOTION_FIELDS: &[(&str, &str)] = &[
    ("tokens", "Tokens"),
    ("easings", "Easings"),
    ("presets", "Presets"),
    ("fps", "Fps"),
];

const WORKING_FIELDS: &[(&str, &str)] = &[("every_ms", "EveryMs"), ("style", "Anim")];

/// What a v1 Net response read becomes.
const RESPONSE: &str = "a Future of a Response: add :Await() (v1 :await()) and read Status, Headers, Body and :Json() (v1 status, headers, body, url, json)";

/// Methods of v1 handles (Session, timer, future, event subscription)
/// and what v2 has instead. A call of one, on any receiver, gets a TODO.
fn v1_method(method: &str) -> Option<(&'static str, &'static str)> {
    const SESSION: &str = "Session";
    Some(match method {
        "send" => (SESSION, "v2 has :Send(text) (Sessions scope drive)"),
        "interrupt" => (SESSION, "v2 has :Interrupt() (Sessions scope drive)"),
        "set_model" => (SESSION, "v2 has :SetModel(model) (Sessions scope drive)"),
        "set_mode" => (SESSION, "v2 has :SetMode(mode) (Sessions scope drive)"),
        "set_effort" => (SESSION, "v2 has :SetEffort(effort) (Sessions scope drive)"),
        "id" => (SESSION, "v2 has the field .Id"),
        "key" => (SESSION, "v2 has no key: use .Id"),
        "status" | "info" => (
            SESSION,
            "v2 has live fields instead (Cwd, Model, Mode, Effort, State, Context, CostUsd)",
        ),
        "todos" => (SESSION, "v2 has the live field .Todos"),
        "agents" => (SESSION, "v2 has Agents:For(session)"),
        "history" => (SESSION, "v2 has Chat:Transcript(session)"),
        "meta" | "set_meta" => (
            SESSION,
            "per-chat data moves to a Storage store with scope = \"thread\" (Storage:GetStore or GetRecord, keyed by the chat id)",
        ),
        "fork" => (SESSION, "v2 has Chat:Fork(session, opts)"),
        "off" => (
            "event handle",
            "a v2 signal's :Connect returns a Connection: call :Disconnect()",
        ),
        "cancel" => (
            "timer or future",
            "a v2 Timer has :Remove(), a Future :Cancel()",
        ),
        "await" => (
            "future",
            "a v2 Future has :Await(), which returns (value, err)",
        ),
        "on_done" => (
            "future",
            "a v2 Future has :Then(function(value, err) ... end)",
        ),
        _ => return None,
    })
}

/// The v1 spec fields of a call that took a callback, and their v2 names
/// (RunSpec, CompleteSpec, StartSpec); then the fields of its result.
type Spec = (
    &'static [(&'static str, &'static str)],
    &'static str,
    &'static [&'static str],
);

fn spec_fields(path: &str) -> Option<Spec> {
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
            &["Program"],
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
            &["Prompt"],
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
            "the started Session",
            &["Cwd", "Prompt", "Name"],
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
#[derive(Debug, Clone)]
struct Scope {
    /// From its parameter list to its `end`.
    whole: (usize, usize),
    body: (usize, usize),
    kind: Kind,
    /// The parameter the rewrite gave it: `session` or `inv`, or another
    /// name when that one is taken there.
    var: String,
    /// The v1 `ctx` parameter's name.
    ctx: Option<String>,
    /// A command's v1 `args` parameter's name.
    args: Option<String>,
    /// An event handler's v1 `event` parameter's name, and the v2 signal
    /// it connects (`TurnEnded`): its fields are renamed where v2 has them.
    event: Option<(String, &'static str)>,
}

/// Where a v1 event field is in v2.
enum Field {
    /// A field of the session the signal passes first.
    Session(&'static str),
    /// A field of what the signal passes for the v1 event.
    Event(&'static str),
    /// What the signal passes is the value itself (Ended's reason).
    Itself,
}

/// The v1 event field `field` in a handler of the v2 signal `signal`
/// (Sessions.d.luau, Agents.d.luau), where v2 has it under another name.
fn event_field(signal: &str, field: &str) -> Option<Field> {
    use Field::{Event, Itself, Session};
    Some(match (signal, field) {
        (_, "session_id") => Session("Id"),
        ("Opened" | "Closed", "cwd") => Session("Cwd"),
        ("UserSent" | "TextFinished" | "ThinkingFinished" | "Notice", "text") => Event("Text"),
        ("TurnEnded" | "ToolFinished", "is_error") => Event("IsError"),
        ("TurnEnded" | "BackgroundEnded" | "ThinkingFinished", "duration_ms") => {
            Event("DurationMs")
        }
        ("TurnEnded" | "TextFinished" | "ToolCalled", "at_ms") => Event("AtMs"),
        ("TurnEnded", "model") => Event("Model"),
        ("ToolCalled" | "ThinkingFinished", "id") => Event("Id"),
        ("ToolCalled", "name") => Event("Name"),
        ("ToolCalled", "input") => Event("Input"),
        ("ToolFinished", "output") => Event("Output"),
        ("Notice", "level") => Event("Level"),
        ("Ended", "reason") => Itself,
        _ => return None,
    })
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
    /// Every name used or bound, with where: what a new name must not
    /// capture.
    idents: Vec<(usize, String)>,
    /// Strings and comments that span lines.
    long: &'a [(usize, usize)],
    /// Each `...` used as a value, and the bodies of the functions that
    /// take `...`.
    varargs: &'a [usize],
    vararg_fns: &'a [(usize, usize)],
    edits: Vec<Edit>,
    /// (line start, text).
    todos: BTreeSet<(usize, String)>,
    scopes: Vec<Scope>,
    /// The arguments of `h7.theme` calls: raw colours belong there.
    palettes: Vec<(usize, usize)>,
    found: Found,
}

/// Rewrites one file. The error says why the source or the result does
/// not parse.
pub fn rewrite(src: &str, plugin: &Plugin) -> Result<(String, Found), String> {
    let ast = parse(src)?;
    let scan = scan(&ast);
    let mut idents: Vec<(usize, String)> = (scan.names.iter())
        .map(|n| (n.start, n.name.clone()))
        .chain(scan.chains.iter().map(|c| (c.start, c.head.clone())))
        .chain(scan.binders.iter().map(|b| (b.from, b.name.clone())))
        .collect();
    idents.sort();
    let mut r = Rewrite {
        src,
        plugin,
        binders: &scan.binders,
        idents,
        long: &scan.long,
        varargs: &scan.varargs,
        vararg_fns: &scan.vararg_fns,
        edits: Vec::new(),
        todos: BTreeSet::new(),
        scopes: Vec::new(),
        palettes: Vec::new(),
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
        // A comment is one line: a string's newlines would end it.
        let text = text.into().replace(['\n', '\r'], " ");
        self.todos.insert((self.line_start(at), text));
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

    /// Whether `name` is used or bound in `range` (the whole file: None).
    fn used(&self, name: &str, range: Option<(usize, usize)>) -> bool {
        self.idents
            .iter()
            .any(|(at, n)| n == name && range.is_none_or(|(from, to)| from <= *at && *at < to))
    }

    /// `base`, or `base2`, `base3`... : the first not used in `range`.
    fn fresh(&self, base: &str, range: Option<(usize, usize)>, also: &[String]) -> String {
        let mut name = base.to_string();
        let mut n = 2;
        while self.used(&name, range) || also.contains(&name) {
            name = format!("{base}{n}");
            n += 1;
        }
        name
    }

    /// The file-wide local a service (or `defaultStore`,
    /// `discordPresence`) gets: its own name unless the file has that
    /// name already.
    fn local(&self, global: &str) -> String {
        self.fresh(global, None, &[])
    }

    /// The parameter a rewritten handler spanning `whole` gets: `base`
    /// unless the handler, or a handler around it, uses that name.
    fn param(&self, base: &str, whole: (usize, usize)) -> String {
        let outer: Vec<String> = (self.scopes.iter())
            .filter(|s| s.whole.0 <= whole.0 && whole.1 <= s.whole.1)
            .map(|s| s.var.clone())
            .collect();
        self.fresh(base, Some(whole), &outer)
    }

    /// Whether the file binds `name` (a parameter, `local` or `for`) where
    /// `at` is.
    fn bound(&self, name: &str, at: usize) -> bool {
        self.binders
            .iter()
            .any(|b| b.name == name && b.from <= at && at < b.to)
    }

    /// Whether `ctx` at `at` is a v1 ctx: a parameter (handlers pass it
    /// on to helpers) or not bound at all, not a `local` or `for` name.
    fn v1_ctx(&self, at: usize) -> bool {
        (self.binders.iter())
            .filter(|b| b.name == "ctx" && b.from <= at && at < b.to)
            .max_by_key(|b| b.from)
            .is_none_or(|b| b.param)
    }

    fn run(&mut self, scan: &Scan) {
        self.header();
        if self.plugin.init
            && let Some(at) = scan.returns
        {
            self.exported(at);
        } else if self.plugin.init && self.plugin.provides {
            // [exports] is written from the manifest: Plugins:Export needs
            // the service.
            self.use_service("Plugins");
        }
        // Handlers first: they open the scopes the `ctx` rules need. An
        // `h7` the file binds itself is not the API.
        for chain in &scan.chains {
            if chain.head != "h7" {
                continue;
            }
            if !self.bound("h7", chain.start) {
                self.h7(chain);
            } else if let Some((field, _)) = chain.fields.first() {
                self.todo(
                    chain.start,
                    format!("h7 is a local name here: if it holds the v1 API, migrate h7.{field} by hand"),
                );
            }
        }
        for chain in &scan.chains {
            if chain.head != "h7" {
                self.in_scope(chain);
            }
        }
        for name in &scan.names {
            if name.name == "h7" && !self.bound("h7", name.start) {
                self.todo(
                    name.start,
                    "the v1 h7 table used as a value: the calls made through it are not migrated; call the v2 services (h7:GetService) by hand and declare them in plugin.toml",
                );
                continue;
            }
            self.bare(name.start, name.end, &name.name);
        }
        for (at, text) in &scan.strings {
            if self.palettes.iter().any(|(s, e)| s <= at && at < e) {
                continue;
            }
            if let Some(token) = nearest_token(text) {
                self.todo(
                    *at,
                    format!("raw colour \"{text}\": use a Theme token (nearest: \"{token}\")"),
                );
            }
        }
    }

    /// Whether the line starting at `at` starts inside a string or
    /// comment that spans lines.
    fn in_long(&self, at: usize) -> Option<usize> {
        (self.long.iter())
            .find(|(from, to)| *from < at && at < *to)
            .map(|(from, _)| *from)
    }

    /// `--! permissions: a, b` and `--! run: x` lines, anywhere, go to the
    /// manifest (split on commas and spaces, as v1 read them); the file
    /// starts with `--!strict`, and `--!nonstrict` / `--!nocheck` go. Lines inside a long string are its text.
    fn header(&mut self) {
        let src = self.src;
        let mut at = 0;
        let mut strict = false;
        let mut leading = true;
        for line in src.split_inclusive('\n') {
            if self.in_long(at).is_some() {
                leading = false;
                at += line.len();
                continue;
            }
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
                Some(mode @ ("nonstrict" | "nocheck")) => {
                    self.edit(at, at + line.len(), "");
                    self.todo(
                        at,
                        format!("this file was --!{mode}: v2 plugins are --!strict; fix the type errors it reports"),
                    );
                }
                Some(_) => {}
                None => leading = false,
            }
            at += line.len();
        }
        if !strict {
            self.edit(0, 0, "--!strict\n");
        }
    }

    /// `return x` at the end of `init.luau`: v1 handed `x` to the plugins
    /// that `h7.require`d this one; v2 shares it through `Plugins:Export`.
    fn exported(&mut self, at: usize) {
        self.found.exports = true;
        self.use_service("Plugins");
        let plugins = self.local("Plugins");
        self.todo(
            at,
            format!("v1 handed this value to the plugins that h7.require this one: in v2 call {plugins}:Export(value) at load, declare `export type Exports` in src/exports.luau and [exports] in plugin.toml"),
        );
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
            ("on", Some(call)) => {
                let connected = self.on(chain, call);
                match &chain.after_method {
                    Some((method, start, end)) if connected && method == "off" => {
                        self.edit(*start, *end, "Disconnect");
                    }
                    _ => self.after_method(chain, "on"),
                }
            }
            ("approvals.on_request", Some(call)) => self.narrow(chain, call, callee_end),
            ("command", Some(call)) => self.command(chain, call),
            ("key", Some(call)) => self.key(chain, call),
            ("config", Some(call)) => self.config(chain, call),
            ("require", Some(call)) => self.require(chain, call),
            ("about", Some(_)) => self.about(chain, callee_end),
            ("theme", Some(call)) => self.theme(chain, call, callee_end),
            ("motion", Some(call)) => {
                self.use_service("Theme");
                self.need_scope("theme", "define");
                self.found.lasting.insert("Theme:SetMotion");
                let local = self.local("Theme");
                self.edit(chain.start, callee_end, format!("{local}:SetMotion"));
                self.spec_table(chain, call.args.first(), MOTION_FIELDS, String::new(), &[]);
            }
            ("working_words", Some(call)) => self.working_words(chain, call, callee_end),
            ("sessions" | "session", Some(_)) => self.sessions(chain, &path, callee_end),
            (p, Some(call)) if renamed(p).is_some() => {
                let (service, method) = renamed(p).unwrap_or_default();
                self.use_service(service);
                self.found.fs_reads |= matches!(p, "fs.read" | "fs.exists");
                let local = self.local(service);
                self.edit(chain.start, callee_end, format!("{local}:{method}"));
                if matches!(p, "after" | "every") {
                    self.timer(chain, call, method);
                }
                self.after_method(chain, p);
            }
            (p, Some(call)) if reshaped(p).is_some() => {
                self.reshaped(chain, call, p, callee_end);
                self.after_method(chain, p);
            }
            // Passed as a value, as in `pcall(h7.complete, spec, fn)`.
            (p, None) if renamed(p).is_some() || reshaped(p).is_some() => {
                let (service, method) = renamed(p).or_else(|| reshaped(p)).unwrap_or_default();
                self.use_service(service);
                if let Some((key, scope)) = reshaped_scope(p) {
                    self.need_scope(key, scope);
                }
                self.found.fs_reads |= matches!(p, "fs.read" | "fs.exists");
                let local = self.local(service);
                self.todo(
                    chain.start,
                    format!("h7.{p} passed as a value: call {local}:{method} instead"),
                );
            }
            ("store", _) => self.store_alias(chain),
            (p, Some(_)) if p.starts_with("store.") => self.store(chain, p, callee_end),
            (p, None) if p.starts_with("store.") => {
                self.use_service("Storage");
                self.found.store = true;
                let store = self.local("defaultStore");
                self.todo(
                    chain.start,
                    format!(
                        "h7.{p} passed as a value: call {store}:Get, :Set, :Remove or :Keys instead"
                    ),
                );
            }
            (p, None) if p.starts_with("settings.") && chain.fields.len() == 2 => {
                let key = chain.fields[1].0.clone();
                self.setting(chain.start, callee_end, &key, chain.assigned);
            }
            (p, _) if p.starts_with("presence.") => self.presence(chain, p, call, callee_end),
            ("on", None) => self.todo(
                chain.start,
                "h7.on passed as a value: connect v2 signals instead",
            ),
            // `h7["x"]`, `h7(...)`: a v1 call the rewrite cannot name.
            ("", _) if matches!(chain.next, Next::Other | Next::Call(_)) => self.todo(
                chain.start,
                "h7 indexed with a computed key: migrate this v1 API access by hand",
            ),
            ("", _) => {}
            (p, _) => self.todo(
                chain.start,
                format!("h7.{p} has no mechanical v2 equivalent: see the v2 API reference"),
            ),
        }
    }

    /// `h7.working_words(words, { every_ms, style })` ->
    /// `UI:SetWorkingWords(words, { EveryMs, Anim })`.
    fn working_words(&mut self, chain: &Chain, call: &CallArgs, callee_end: usize) {
        self.use_service("UI");
        self.found.lasting.insert("UI:SetWorkingWords");
        let local = self.local("UI");
        self.edit(chain.start, callee_end, format!("{local}:SetWorkingWords"));
        let Some(opts) = call.args.get(1) else {
            return;
        };
        if self.text(opts.start, opts.end).trim() == "nil" {
            return;
        }
        let style = matches!(&opts.kind, ArgKind::Table(t)
            if t.iter().any(|f| f.key.as_ref().is_some_and(|k| k.0 == "style")));
        let todo = if style {
            "v1 style is Anim now: a v2 motion Preset name; check the value".to_string()
        } else {
            String::new()
        };
        self.spec_table(chain, Some(opts), WORKING_FIELDS, todo, &[]);
    }

    /// `h7.sessions()` -> `Sessions.All:Get()`; `h7.session(id)` ->
    /// `Sessions:Get(id)`.
    fn sessions(&mut self, chain: &Chain, path: &str, callee_end: usize) {
        self.use_service("Sessions");
        self.need_scope("sessions", "read");
        let local = self.local("Sessions");
        let call = if path == "sessions" {
            ".All:Get"
        } else {
            ":Get"
        };
        self.edit(chain.start, callee_end, format!("{local}{call}"));
        self.todo(
            chain.start,
            "a v2 Session is not the v1 table: fields are PascalCase, busy and waiting are session.State:Get(), and fields that change are ReadValues (read them with :Get())",
        );
    }

    /// `h7.theme(name, colours)` -> `Theme:Register(name, colours)`.
    fn theme(&mut self, chain: &Chain, call: &CallArgs, callee_end: usize) {
        self.use_service("Theme");
        self.need_scope("theme", "define");
        self.found.lasting.insert("Theme:Register");
        let local = self.local("Theme");
        self.edit(chain.start, callee_end, format!("{local}:Register"));
        if let Some(palette) = call.args.get(1) {
            self.palettes.push((palette.start, palette.end));
        }
        self.todo(
            chain.start,
            format!("{local}:Register only defines the palette (v1 h7.theme also made it the active one): call {local}:Use(name) if it should be, and give every v2 Token"),
        );
    }

    /// A v1 Timer or Future method called right on the call's result, as
    /// in `h7.spawn(f):await()`.
    fn after_method(&mut self, chain: &Chain, path: &str) {
        let Some((method, start, end)) = &chain.after_method else {
            return;
        };
        let timer = matches!(path, "after" | "every");
        let v2 = match (method.as_str(), timer) {
            ("cancel", true) => "Remove",
            ("cancel", false) => "Cancel",
            ("await", false) => "Await",
            ("on_done", false) => "Then",
            _ => {
                if let Some((what, hint)) = v1_method(method) {
                    self.todo(
                        chain.start,
                        format!("if this is a v1 {what}, :{method} is gone: {hint}"),
                    );
                }
                return;
            }
        };
        self.edit(*start, *end, v2);
        if v2 == "Await" || v2 == "Then" {
            self.todo(
                chain.start,
                format!("a v2 Future's :{v2} gives (value, err): check how the result is used"),
            );
        }
    }

    /// `Tasks:Delay` and `:Every` call `fn` with no arguments; v1 passed
    /// a `ctx` about no session.
    fn timer(&mut self, chain: &Chain, call: &CallArgs, method: &str) {
        let takes_ctx = match call.args.get(1).map(|a| &a.kind) {
            Some(ArgKind::Func(f)) => !f.params.is_empty(),
            Some(_) => true,
            None => false,
        };
        if takes_ctx {
            self.todo(
                chain.start,
                format!("Tasks:{method} calls fn with no arguments (v1 passed a ctx): drop the parameter and what used it; the Timer it returns has :Remove() (v1 :cancel())"),
            );
        }
    }

    /// `local store = h7.store` -> the default store; the calls on it
    /// become methods.
    fn store_alias(&mut self, chain: &Chain) {
        self.use_service("Storage");
        self.found.store = true;
        let store = self.local("defaultStore");
        let end = chain.fields.last().map_or(chain.head_end, |f| f.1);
        self.edit(chain.start, end, store.clone());
        self.todo(
            chain.start,
            format!("h7.store is {store} here: its v1 calls store.get(k), .set, .delete and .keys are {store}:Get(k), :Set, :Remove and :Keys"),
        );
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
        let (service, method) = reshaped(path).unwrap_or_default();
        self.use_service(service);
        if let Some((key, scope)) = reshaped_scope(path) {
            self.need_scope(key, scope);
        }
        let local = self.local(service);
        self.edit(chain.start, callee_end, format!("{local}:{method}"));
        match path {
            "http.request" => {
                let todo = format!("Net:Request returns {RESPONSE}");
                self.spec_table(chain, call.args.first(), REQUEST_FIELDS, todo, &[]);
                return;
            }
            "http.get" | "http.post" => {
                self.net_short(chain, call, method);
                return;
            }
            "os.notify" => {
                self.spec_table(
                    chain,
                    call.args.first(),
                    NOTE_FIELDS,
                    String::new(),
                    &["Title", "Body"],
                );
                return;
            }
            _ => {}
        }
        let Some((fields, result, required)) = spec_fields(path) else {
            return;
        };
        let mut left = Vec::new();
        let mut missing = Vec::new();
        let mut notes = Vec::new();
        match call.args.first() {
            Some(Arg {
                kind: ArgKind::Table(table),
                start: open,
                ..
            }) => {
                let given =
                    |v1: &str| (table.iter()).any(|f| f.key.as_ref().is_some_and(|k| k.0 == v1));
                for (v1, v2) in fields {
                    if required.contains(v2) && !given(v1) {
                        missing.push(*v2);
                    }
                }
                if path == "run" && !given("timeout") {
                    // v1 waited 60 s by default, v2 waits 30 s.
                    self.edit(open + 1, open + 1, " TimeoutMs = 60000,");
                }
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
                            if *v1 == "timeout" {
                                let (from, to) = (field.value.start, field.value.end);
                                let text = self.text(from, to);
                                // A number literal (not `inf` or `nan`, names in Luau).
                                let literal = text.starts_with(|c: char| {
                                    c.is_ascii_digit() || c == '.' || c == '-'
                                });
                                let ms = match text
                                    .parse::<f64>()
                                    .ok()
                                    .filter(|_| literal)
                                    .ok_or(())
                                {
                                    Ok(s) => timeout_ms(Some(s)).to_string(),
                                    Err(_) if text == "nil" => timeout_ms(None).to_string(),
                                    Err(_) => {
                                        notes.push("TimeoutMs = (x or 60) * 1000 assumes 0 < x <= 600: v1 waited 60 s for x <= 0 and at most 600 s, and v2 refuses more than 600000");
                                        format!("({text} or 60) * 1000")
                                    }
                                };
                                self.edit(from, to, ms);
                            }
                        }
                        None => left.push(name.clone()),
                    }
                }
            }
            _ => {
                left.push("a spec built elsewhere".into());
                if path == "run" {
                    left.push(
                        "its timeout (v1: seconds, default 60; v2: TimeoutMs, default 30000)"
                            .into(),
                    );
                }
            }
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
        if !missing.is_empty() {
            todo.push_str(&format!("; v2 requires {}", missing.join(", ")));
        }
        for note in notes {
            todo.push_str(&format!("; {note}"));
        }
        self.todo(chain.start, todo);
    }

    /// `h7.approvals.on_request(fn)` -> `Approvals:Narrow(fn)`.
    fn narrow(&mut self, chain: &Chain, call: &CallArgs, callee_end: usize) {
        self.use_service("Approvals");
        self.need_scope("approvals", "narrow");
        let local = self.local("Approvals");
        self.edit(chain.start, callee_end, format!("{local}:Narrow"));
        let mut todo = "the shapes changed: v1's request had input, cwd, mode, eligible and offer = { label, scopes }, and its verdict pass/allow/deny with offer = false or { scopes }; v2's request is { Id, Session, Tool (a ToolCall), AgentId, Offer (the scope list) }, and the verdict is nil (pass) or { Verdict = \"ask\" or \"deny\", Reason, Offer } (a subset of the request's Offer; {} removes it; there is no allow); the narrower cannot yield".to_string();
        if call.args.len() != 1 {
            todo.push_str("; Narrow takes the function only");
        }
        self.todo(chain.start, todo);
    }

    /// A spec table's fields renamed; a TODO when one is left, a required
    /// one is missing, or the spec is not a table here. `todo` says what
    /// else to check ("" for nothing).
    fn spec_table(
        &mut self,
        chain: &Chain,
        spec: Option<&Arg>,
        names: &[(&str, &str)],
        todo: String,
        required: &[&str],
    ) {
        let mut notes = Vec::new();
        match spec.map(|a| &a.kind) {
            Some(ArgKind::Table(table)) => {
                let left = self.rename_fields(table, names);
                if !left.is_empty() {
                    notes.push(format!("fields with no v2 name: {}", left.join(", ")));
                }
                let given: Vec<&str> = (table.iter())
                    .filter_map(|f| f.key.as_ref())
                    .filter_map(|(k, _, _)| names.iter().find(|(v1, _)| *v1 == k.as_str()))
                    .map(|(_, v2)| *v2)
                    .collect();
                let missing: Vec<&str> = (required.iter())
                    .filter(|r| !given.contains(*r))
                    .copied()
                    .collect();
                if !missing.is_empty() {
                    notes.push(format!("v2 requires {}", missing.join(", ")));
                }
            }
            _ => notes.push("the spec is built elsewhere: rename its fields".into()),
        }
        match (notes.is_empty(), todo.is_empty()) {
            (true, true) => {}
            (true, false) => self.todo(chain.start, todo),
            (false, true) => self.todo(chain.start, notes.join("; ")),
            (false, false) => self.todo(chain.start, format!("{todo}; {}", notes.join("; "))),
        }
    }

    /// `h7.http.get(url, opts)` and `.post(url, body, opts)` -> `Net:Get(url,
    /// headers)` and `Net:Post(url, body, headers)`.
    fn net_short(&mut self, chain: &Chain, call: &CallArgs, method: &str) {
        let at = if method == "Get" { 1 } else { 2 };
        let mut todo = format!("Net:{method} returns {RESPONSE}");
        match call.args.get(at) {
            None => {}
            Some(Arg {
                kind: ArgKind::Table(opts),
                start,
                end,
            }) => {
                let headers = opts
                    .iter()
                    .find(|f| f.key.as_ref().is_some_and(|k| k.0 == "headers"));
                let others: Vec<String> = (opts.iter())
                    .filter_map(|f| f.key.as_ref().map(|k| k.0.clone()))
                    .filter(|k| k != "headers")
                    .collect();
                if opts.iter().any(|f| f.key.is_none()) {
                    todo.push_str("; its options are headers now: pass the headers table");
                } else {
                    // Around the headers value, so edits inside it still apply.
                    match headers {
                        Some(h) => {
                            self.edit(*start, h.value.start, "");
                            self.edit(h.value.end, *end, "");
                        }
                        None => self.edit(*start, *end, "nil"),
                    }
                    if !others.is_empty() {
                        todo.push_str(&format!(
                            "; options dropped: {} (Net:Request takes TimeoutMs and MaxBytes)",
                            others.join(", ")
                        ));
                    }
                }
            }
            Some(_) => todo.push_str(&format!(
                "; argument {} is the headers table now (v1: options with headers)",
                at + 1
            )),
        }
        self.todo(chain.start, todo);
    }

    /// `h7.presence.set(a)` -> `discordPresence:Set(a)`, on one Presence
    /// connection made at the top.
    fn presence(&mut self, chain: &Chain, path: &str, call: Option<&CallArgs>, callee_end: usize) {
        self.use_service("Presence");
        self.found.presence = true;
        let conn = self.local("discordPresence");
        match (path, call) {
            ("presence.set", Some(call)) => {
                self.edit(chain.start, callee_end, format!("{conn}:Set"));
                self.spec_table(
                    chain,
                    call.args.first(),
                    ACTIVITY_FIELDS,
                    String::new(),
                    &[],
                );
            }
            ("presence.clear", Some(_)) => {
                self.edit(chain.start, callee_end, format!("{conn}:Clear"))
            }
            _ => self.todo(
                chain.start,
                format!("h7.{path}: use the Presence connection ({conn}:Set, :Clear)"),
            ),
        }
    }

    /// `h7.on("turn_ended", function(event, ctx) ... end)` ->
    /// `Sessions.TurnEnded:Connect(function(session, event) ... end)`.
    /// Whether the call now connects a signal.
    fn on(&mut self, chain: &Chain, call: &CallArgs) -> bool {
        let (kind, opts) = match call.args.as_slice() {
            [first, _] | [first, _, _] if !matches!(first.kind, ArgKind::Str(_)) => {
                self.todo(
                    chain.start,
                    "h7.on with a computed event: connect each v2 signal by hand",
                );
                return false;
            }
            [
                Arg {
                    kind: ArgKind::Str(kind),
                    ..
                },
                _,
            ] => (kind.clone(), None),
            [
                Arg {
                    kind: ArgKind::Str(kind),
                    ..
                },
                _,
                opts,
            ] => (kind.clone(), Some(opts)),
            _ => {
                self.todo(
                    chain.start,
                    "h7.on takes (event, fn, opts): connect each v2 signal by hand",
                );
                return false;
            }
        };
        if kind == "*" {
            self.todo(
                chain.start,
                "h7.on(\"*\"): v2 has no wildcard; pick signals or bind values",
            );
            return false;
        }
        let Some((service, name)) = signal(&kind) else {
            let text = match kind.split_once('.') {
                // Claude's hook calls (`claude.pre_tool_use`), not the bus.
                Some(("claude", hook)) => format!(
                    "the v1 Claude hook event \"{kind}\" is Backends.Hook in v2 (Signal<Session, RawHook>, observe only): connect it, keep the calls whose Name is the {hook} hook, and declare backends with scopes = [\"hooks\"]"
                ),
                // `<plugin>.<name>`: another plugin's bus event.
                Some((provider, _)) if !provider.is_empty() => format!(
                    "the v1 bus event \"{kind}\" is gone (v2 has no bus): read what {provider} shares through Plugins:Get(\"{provider}\") (its exports) and add it under [dependencies]"
                ),
                _ => match approval_signal(&kind) {
                    Some(text) => text,
                    None => format!(
                        "no v2 signal is the v1 event \"{kind}\": bind a value (Session.State, Agents:For) or pick a signal"
                    ),
                },
            };
            self.todo(chain.start, text);
            return false;
        };
        self.use_service(service);
        if service == "Agents" {
            self.need_scope("agents", "read");
        }
        if kind == "background_ended" {
            self.todo(
                chain.start,
                "v1's ctx was the session that started the background thread; Agents.BackgroundEnded passes the background thread itself, so ctx.notify and ctx.session now point at it: keep the starting session (from where Agents:Start ran) to notify that one",
            );
        }
        let local = self.local(service);
        let handler = &call.args[1];
        self.edit(
            chain.start,
            handler.start,
            format!("{local}.{name}:Connect("),
        );
        if let Some(opts) = opts {
            self.edit(handler.end, opts.end, "");
            self.todo(
                chain.start,
                format!("h7.on options dropped ({}): v1 from_folders applied to bus events from folder plugins only, and a v2 signal takes no options", self.short(opts.start, opts.end)),
            );
        }
        let args = signal_args(name);
        let shape = std::iter::once("Session")
            .chain(args.iter().copied())
            .collect::<Vec<_>>()
            .join(", ");
        match &handler.kind {
            ArgKind::Func(f) => {
                let whole = (f.params_open, f.body.1);
                let var = self.param("session", whole);
                let event = f.params.first().filter(|p| *p != "_" && *p != "...");
                let mut params = var.clone();
                match (event, args) {
                    (Some(event), []) => self.todo(
                        handler.start,
                        format!("{service}.{name} passes the session only: `{event}` (the v1 event) is gone, read what it held from the session"),
                    ),
                    (Some(event), [.., last]) => {
                        // The v1 event is the last value: for ToolFinished
                        // the ToolResult, after the ToolCall.
                        if args.len() > 1 {
                            let call = self.fresh("call", Some(whole), &[var.clone(), event.clone()]);
                            params.push_str(&format!(", {call}"));
                        }
                        params.push_str(&format!(", {event}"));
                        self.todo(
                            handler.start,
                            format!("{service}.{name} passes ({shape}): `{event}` is now the {last}; check the fields used on it"),
                        );
                    }
                    _ => {}
                }
                if f.params.last().is_some_and(|p| p == "...") {
                    params.push_str(", ...");
                    self.todo(
                        handler.start,
                        format!("the handler takes ...: v1 passed (event, ctx), {service}.{name} passes ({shape}): check what it reads from ..."),
                    );
                }
                self.edit(f.params_open, f.params_close + 1, format!("({params})"));
                self.scopes.push(Scope {
                    whole,
                    body: f.body,
                    kind: Kind::Event,
                    var,
                    ctx: f.params.get(1).cloned(),
                    args: None,
                    event: event.map(|e| (e.clone(), name)),
                });
            }
            _ => self.todo(
                handler.start,
                format!("{service}.{name} passes ({shape}), not (event, ctx): update the handler"),
            ),
        }
        true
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
                _ => {
                    self.todo(
                        chain.start,
                        format!("a computed description: write it as description under [commands.{command}] in plugin.toml"),
                    );
                    String::new()
                }
            };
            self.found.commands.insert(command.clone(), description);
        } else {
            self.todo(
                chain.start,
                "a computed command name: declare it under [commands] in plugin.toml",
            );
        }
        let head = format!(
            "{}:Command({{ Name = {}, Description = {}, Run = ",
            self.local("Input"),
            self.text(name.start, name.end),
            self.text(desc.start, desc.end)
        );
        self.handler(chain, call, run, head, 1);
    }

    /// `h7.key("ctrl+b", "threads", fn)` ->
    /// `Input:Map({ Action = "threads", Keys = "ctrl+b", Desc = "threads", Run = fn })`.
    fn key(&mut self, chain: &Chain, call: &CallArgs) {
        let (keys, desc, run, opts) = match call.args.as_slice() {
            [keys, desc, run] => (keys, desc, run, None),
            [keys, desc, run, opts] => (keys, desc, run, Some(opts)),
            _ => {
                self.todo(
                    chain.start,
                    "h7.key: rewrite as Input:Map{Action, Keys, Desc, Run}",
                );
                return;
            }
        };
        // v1 fired any key with after_ms only after quiet time, never on
        // a press: that is Input:Idle, whatever the key name.
        if matches!(&keys.kind, ArgKind::Str(k) if k == "idle") || self.after_ms(opts).is_some() {
            self.idle(chain, call, run, opts);
            return;
        }
        let (ArgKind::Str(k), ArgKind::Str(d)) = (&keys.kind, &desc.kind) else {
            self.todo(
                chain.start,
                format!("h7.key with computed keys: rewrite as Input:Map, declare [keys.<action>] and, if the plugin loads lazily, add \"key:{}.<action>\" to [load] on", self.plugin.name),
            );
            return;
        };
        if let Some(opts) = opts {
            self.edit(run.end, opts.end, "");
            self.todo(
                chain.start,
                format!("h7.key options dropped ({}): a key that fires after quiet time is Input:Idle{{AfterMs, Run}} in v2", self.short(opts.start, opts.end)),
            );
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
            "{}:Map({{ Action = \"{action}\", Keys = {}, Desc = {}, Run = ",
            self.local("Input"),
            self.text(keys.start, keys.end),
            self.text(desc.start, desc.end)
        );
        self.handler(chain, call, run, head, 0);
    }

    /// `h7.key("idle", desc, fn, { after_ms = n })` ->
    /// `Input:Idle({ AfterMs = n, Run = fn })`. Without a literal after_ms
    /// the call stays as it is: v1 never fired a key whose after_ms was
    /// nil, and AfterMs = 0 would fire after every input.
    fn idle(&mut self, chain: &Chain, call: &CallArgs, run: &Arg, opts: Option<&Arg>) {
        let Some(after) = self.after_ms(opts) else {
            let why = match opts {
                Some(o)
                    if !matches!(o.kind, ArgKind::Table(_))
                        && self.text(o.start, o.end).trim() != "nil" =>
                {
                    format!(
                        "after_ms comes from {} and may be nil, where the v1 idle key never fired",
                        self.short(o.start, o.end)
                    )
                }
                _ => "the v1 idle key had no after_ms, so it never fired".to_string(),
            };
            self.todo(
                chain.start,
                format!("{why}: delete it, or rewrite as Input:Idle{{AfterMs, Run}}"),
            );
            return;
        };
        self.use_service("Input");
        self.found.lasting.insert("Input:Idle");
        if let Some(opts) = opts {
            self.edit(run.end, opts.end, "");
        }
        let head = format!("{}:Idle({{ AfterMs = {after}, Run = ", self.local("Input"));
        self.handler(chain, call, run, head, 0);
    }

    /// The value of a literal, non-nil `after_ms` in a key's options.
    fn after_ms(&self, opts: Option<&Arg>) -> Option<String> {
        let Some(Arg {
            kind: ArgKind::Table(fields),
            ..
        }) = opts
        else {
            return None;
        };
        (fields.iter())
            .find(|f| f.key.as_ref().is_some_and(|k| k.0 == "after_ms"))
            .map(|f| self.text(f.value.start, f.value.end).trim().to_string())
            .filter(|v| v != "nil")
    }

    /// A command's or key's handler gets an Invocation: `inv`. `ctx` was
    /// the v1 parameter at `ctx_at`; a command's `args` was the first.
    fn handler(&mut self, chain: &Chain, call: &CallArgs, run: &Arg, head: String, ctx_at: usize) {
        self.edit(chain.start, run.start, head);
        self.edit(call.close.0, call.close.1, " })");
        match &run.kind {
            ArgKind::Func(f) => {
                let whole = (f.params_open, f.body.1);
                let var = self.param("inv", whole);
                let rest = if f.params.last().is_some_and(|p| p == "...") {
                    self.todo(
                        run.start,
                        format!("the handler takes ...: v2 passes only the Invocation ({var}), so ... is empty: read {var}.Args and {var}.Session instead"),
                    );
                    ", ..."
                } else {
                    ""
                };
                self.edit(f.params_open, f.params_close + 1, format!("({var}{rest})"));
                let named = |i: usize| {
                    f.params
                        .get(i)
                        .filter(|p| *p != "_" && *p != "...")
                        .cloned()
                };
                self.scopes.push(Scope {
                    whole,
                    body: f.body,
                    kind: Kind::Invocation,
                    var,
                    ctx: named(ctx_at),
                    args: if ctx_at == 1 { named(0) } else { None },
                    event: None,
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
            Some(own) if !own.contains('.') => {
                self.setting(chain.start, chain.end, own, false);
                // v1 h7.config read the stored value: nil while unset,
                // whatever the declared default. (Optional settings get
                // their own TODO; a secret stays nil while unset.)
                if (self.plugin.settings.get(own)).is_some_and(|s| !s.secret && !s.optional) {
                    self.todo(
                        chain.start,
                        format!("v1 h7.config read \"{own}\" raw (nil while unset, no default); the Settings getter gives the declared default: check the nil tests"),
                    );
                }
            }
            _ => self.todo(
                chain.start,
                format!("h7.config(\"{key}\") reads a key that is not this plugin's: v2 plugins read only their own settings"),
            ),
        }
    }

    /// A read of this plugin's setting `key`, from `start` to `end`;
    /// `assigned`: it is set, not read.
    fn setting(&mut self, start: usize, end: usize, key: &str, assigned: bool) {
        if assigned {
            self.todo(
                start,
                format!("h7.settings.{key} is assigned: v2 settings are read-only to the plugin (Settings:<Getter>(\"{key}\"):Get() reads one); keep the value in a local"),
            );
            return;
        }
        let Some(setting) = self.plugin.settings.get(key).cloned() else {
            self.todo(
                start,
                format!("setting \"{key}\" is not declared: add it under [settings.{key}]"),
            );
            return;
        };
        if setting.secret {
            self.use_service("Secrets");
            let local = self.local("Secrets");
            self.edit(start, end, format!("{local}:Get({key:?})"));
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
        let local = self.local("Settings");
        self.edit(start, end, format!("{local}:{getter}({key:?}):Get()"));
        if getter == "List" && matches!(setting.item.as_str(), "bool" | "int" | "float" | "number")
        {
            let item = &setting.item;
            self.todo(
                start,
                format!("\"{key}\" is a list of {item}: Settings:List gives strings in v2 (\"false\" is truthy): convert each item"),
            );
        }
        if setting.optional && getter != "MaybeString" {
            self.todo(
                start,
                format!("\"{key}\" is optional: v1 read nil while it was unset, Settings:{getter} never gives nil (a list is empty): check the nil tests"),
            );
        }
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
            if self.plugin.modules.contains(module) && self.bound("require", chain.start) {
                self.todo(
                    chain.start,
                    format!("require is a local name here, so it would not be Luau's require: rename that local, then use require(\"./{module}\")"),
                );
            } else if self.plugin.modules.contains(module) {
                let path = format!("./{module}");
                self.edit(chain.start, chain.end, format!("require({path:?})"));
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
            let local = self.local("Plugins");
            self.edit(chain.start, chain.end, format!("{local}:Get({name:?})"));
            self.todo(
                chain.start,
                format!("{name}'s exported functions run in its VM and return a Future in v2: :Await() or :Then the calls (v1 called them directly); its exported values are read-only mirrors"),
            );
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
        let store = self.local("defaultStore");
        self.edit(chain.start, callee_end, format!("{store}:{method}"));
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

    /// The rewritten handler around `at` whose v1 `ctx` or `args` is
    /// `name`, innermost first (an inner handler can use an outer one's),
    /// unless a scope inside it binds `name` again.
    fn handler_at(&self, at: usize, name: &str) -> Option<Scope> {
        let mut around: Vec<&Scope> = (self.scopes.iter())
            .filter(|s| s.body.0 <= at && at < s.body.1)
            .collect();
        around.sort_by_key(|s| s.body.1 - s.body.0);
        let s = around
            .into_iter()
            .find(|s| s.ctx.as_deref() == Some(name) || s.args.as_deref() == Some(name))?;
        if self.rebound(name, at, s.body) {
            return None;
        }
        Some(s.clone())
    }

    /// `event.session_id` and the other v1 event fields inside a
    /// rewritten event handler, as v2 names them (`session.Id`). Whether
    /// the chain was rewritten.
    fn v1_event_field(&mut self, chain: &Chain) -> bool {
        let Some((field, field_end)) = chain.fields.first() else {
            return false;
        };
        if chain.assigned {
            return false;
        }
        let mut around: Vec<&Scope> = (self.scopes.iter())
            .filter(|s| s.body.0 <= chain.start && chain.start < s.body.1)
            .filter(|s| s.event.as_ref().is_some_and(|(e, _)| *e == chain.head))
            .collect();
        around.sort_by_key(|s| s.body.1 - s.body.0);
        let Some(s) = around.first() else {
            return false;
        };
        if self.rebound(&chain.head, chain.start, s.body) {
            return false;
        }
        let Some((_, signal)) = &s.event else {
            return false;
        };
        let text = match event_field(signal, field) {
            Some(Field::Session(f)) => format!("{}.{f}", s.var),
            Some(Field::Event(f)) => format!("{}.{f}", chain.head),
            Some(Field::Itself) => chain.head.clone(),
            None => return false,
        };
        let end = *field_end;
        self.edit(chain.start, end, text);
        true
    }

    /// `ctx.x` and `args` inside a rewritten handler; `ctx.x` anywhere else;
    /// a v1 handle method called on anything.
    fn in_scope(&mut self, chain: &Chain) {
        if self.v1_event_field(chain) {
            return;
        }
        let scope = self.handler_at(chain.start, &chain.head);
        let in_handler = scope
            .as_ref()
            .is_some_and(|s| s.ctx.as_deref() == Some(chain.head.as_str()));
        let field = chain.fields.first().cloned();
        let v1_ctx = chain.head == "ctx" && self.v1_ctx(chain.start);
        let ctx_session = (in_handler || v1_ctx)
            && chain.fields.len() == 1
            && field.as_ref().is_some_and(|f| f.0 == "session");
        if let Next::Method(method, _) = &chain.next
            && !ctx_session
            && let Some((what, hint)) = v1_method(method)
        {
            self.todo(
                chain.start,
                format!("if this is a v1 {what}, :{method} is gone: {hint}"),
            );
        }
        if let Some(s) = &scope
            && s.args.as_deref() == Some(chain.head.as_str())
        {
            self.edit(chain.start, chain.head_end, format!("{}.Args", s.var));
            return;
        }
        let Some((field, field_end)) = field else {
            // `ctx["notify"](...)`: a v1 ctx read the rewrite cannot name.
            if (in_handler || v1_ctx) && matches!(chain.next, Next::Other | Next::Call(_)) {
                self.todo(
                    chain.start,
                    format!(
                        "{} indexed with a computed key: there is no ctx in v2; migrate it by hand",
                        chain.head
                    ),
                );
            }
            return;
        };
        if chain.head == "ctx" && !in_handler && !v1_ctx && scope.is_none() {
            self.todo(
                chain.start,
                format!(
                    "ctx is a local name here: if it holds a v1 ctx, migrate ctx.{field} by hand"
                ),
            );
        }
        let shorthand = match &chain.next {
            Next::Call(call) | Next::Method(_, Some(call)) => !call.paren,
            _ => false,
        };
        if (in_handler || v1_ctx) && shorthand {
            self.todo(
                chain.start,
                format!(
                    "ctx.{field} called without parentheses: rewrite it by hand ({})",
                    ctx_hint(&field)
                ),
            );
            return;
        }
        // The UI calls are rewritten the same in a handler or out of one.
        if (in_handler || v1_ctx)
            && chain.fields.len() == 1
            && let Next::Call(call) = &chain.next
            && matches!(field.as_str(), "status" | "list" | "popup" | "screen")
        {
            self.ui(chain, call, &field);
            return;
        }
        let Some(scope) = scope.filter(|_| in_handler) else {
            if v1_ctx {
                self.todo(
                    chain.start,
                    format!("ctx.{field}: there is no ctx in v2; {}", ctx_hint(&field)),
                );
            }
            return;
        };
        let var = scope.var.clone();
        let target = match scope.kind {
            Kind::Event => var.clone(),
            Kind::Invocation => format!("{var}.Session"),
        };
        match (field.as_str(), scope.kind, &chain.next) {
            ("session", _, Next::Method(method, call)) if chain.fields.len() == 1 => {
                match (method.as_str(), call) {
                    ("fork", Some(call)) => self.fork(chain, call, &target),
                    _ => {
                        self.edit(chain.start, field_end, target);
                        let hint = v1_method(method)
                            .filter(|(what, _)| *what == "Session")
                            .map_or("see Sessions and Chat in the v2 API reference", |(_, h)| h);
                        self.todo(
                            chain.start,
                            format!("the v1 session:{method} is gone: {hint}"),
                        );
                    }
                }
            }
            ("session", _, _) => self.edit(chain.start, field_end, target),
            ("window", Kind::Invocation, Next::Nothing) if chain.fields.len() == 1 => {
                // v1 gave the window's number.
                self.edit(chain.start, field_end, format!("{var}.Window.Id"));
            }
            ("window", Kind::Invocation, _) => {
                self.edit(chain.start, field_end, format!("{var}.Window"));
                self.todo(
                    chain.start,
                    format!("ctx.window was the window's number; {var}.Window is a Window (its number is {var}.Window.Id)"),
                );
            }
            ("notify", _, Next::Call(call)) if chain.fields.len() == 1 => {
                self.use_service("UI");
                let ui = self.local("UI");
                let (method, target) = match scope.kind {
                    Kind::Event => ("Notice", var.clone()),
                    Kind::Invocation => ("Toast", format!("{var}.Window")),
                };
                let sep = if call.args.is_empty() { "" } else { ", " };
                self.edit(
                    chain.start,
                    call.open.1,
                    format!("{ui}:{method}({target}{sep}"),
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
                        let sessions = self.local("Sessions");
                        // Around the id, so edits inside it still apply.
                        self.edit(
                            chain.start,
                            id.start,
                            format!("{var}.Window:OpenSession({sessions}:Get("),
                        );
                        self.edit(id.end, call.close.1, "))");
                        self.todo(
                            chain.start,
                            format!("{sessions}:Get returns nil for an unknown id and {var}.Window:OpenSession takes a Session: check the result for nil first (--!strict rejects it as is)"),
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

    /// `ctx.session:fork(opts)` -> `Chat:Fork(session, opts):Await()`.
    fn fork(&mut self, chain: &Chain, call: &CallArgs, target: &str) {
        self.use_service("Chat");
        self.need_scope("chat", "write");
        let chat = self.local("Chat");
        let sep = if call.args.is_empty() { "" } else { ", " };
        self.edit(
            chain.start,
            call.open.1,
            format!("{chat}:Fork({target}{sep}"),
        );
        self.edit(call.close.1, call.close.1, ":Await()");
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
        let todo = match what {
            "status" => return self.status(chain, call),
            "list" => {
                // v1 showed a list full screen unless its placement was
                // "popup". The columns are copied whole.
                let placement = field(1, "placement").map(|(s, e)| self.text(s, e).to_string());
                let (kind, width, note) = match placement.as_deref() {
                    Some("\"popup\"" | "'popup'") => (
                        "Float",
                        format!(" Width = {},", text_of(field(1, "width"))),
                        "",
                    ),
                    None | Some("nil" | "\"screen\"" | "'screen'") => ("Screen", String::new(), ""),
                    Some(_) => (
                        "Screen",
                        String::new(),
                        " (a UI:Float with Width where its placement is \"popup\")",
                    ),
                };
                let columns = field(1, "columns").map_or("...".to_string(), |(s, e)| {
                    self.text(s, e)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                });
                format!(
                    "ctx.list: make it once as UI:{kind}({{ Id = {key}, Title = {},{width} Render = function(scope, win) return UI.Table({{ Columns = {columns}, Rows = {}, Empty = {}, Header = true }}) end }}){note} and :Open(win) it; check the columns' fields (Key, Title, Align)",
                    text_of(field(1, "title")),
                    text_of(field(1, "rows")),
                    text_of(field(1, "empty")),
                )
            }
            "popup" => {
                format!(
                    "ctx.popup: make it once as UI:Float({{ Id = {key}, Title = {}, Width = {}, Render = function(scope, win) return UI.Column({{ Children = {} }}) end }}) and :Open(win) it; make the lines UI.Text",
                    text_of(field(1, "title")),
                    text_of(field(1, "width")),
                    text_of(field(1, "lines")),
                )
            }
            _ => {
                format!(
                    "ctx.screen: make it once as UI:Screen({{ Id = {key}, Render = function(scope, win) return UI.Column({{ Children = {} }}) end }}) and :Open(win) it; make the lines UI.Text",
                    text_of(arg(1).map(|a| (a.start, a.end))),
                )
            }
        };
        // The skeleton uses the UI service: it is declared and fetched.
        self.use_service("UI");
        let ui = self.local("UI");
        self.todo(chain.start, todo.replace("UI", &ui));
    }

    fn status(&mut self, chain: &Chain, call: &CallArgs) {
        let Some(spans) = call.args.first() else {
            self.todo(chain.start, format!("ctx.status: {}", ctx_hint("status")));
            return;
        };
        // Render is not a vararg function: a `...` of the code around
        // would not compile there.
        let outer_dots = self.varargs.iter().any(|at| {
            (spans.start..spans.end).contains(at)
                && !(self.vararg_fns.iter())
                    .any(|(from, to)| spans.start <= *from && from <= at && at < to)
        });
        if outer_dots {
            self.todo(
                chain.start,
                format!(
                    "ctx.status uses ...: copy what it reads from ... into locals first, since UI:Segment's Render cannot see them; {}",
                    ctx_hint("status")
                ),
            );
            return;
        }
        self.use_service("UI");
        let mut bar = "status";
        match call.args.get(2) {
            Some(Arg {
                kind: ArgKind::Table(opts),
                ..
            }) => {
                if let Some(slot) = opts
                    .iter()
                    .find(|f| f.key.as_ref().is_some_and(|k| k.0 == "slot"))
                {
                    match &slot.value.kind {
                        ArgKind::Str(s) if s == "top" => bar = "top",
                        ArgKind::Str(_) => {}
                        _ => {
                            self.todo(chain.start, "ctx.status with a computed slot: pick the Bar")
                        }
                    }
                }
            }
            Some(opts) if self.text(opts.start, opts.end).trim() != "nil" => {
                let o = self.short(opts.start, opts.end);
                self.todo(
                    chain.start,
                    format!("ctx.status placement ({o}) dropped: its slot = \"top\" is Bar = \"top\" (else \"status\"): pick the Bar"),
                );
            }
            _ => {}
        }
        self.found.segments += 1;
        self.found.lasting.insert("UI:Segment");
        let id = match self.plugin.segments + self.found.segments {
            1 => self.plugin.name.clone(),
            n => format!("{}-{n}", self.plugin.name),
        };
        let ui = self.local("UI");
        // The spans move into Render: its parameters must not capture them.
        let used = Some((spans.start, spans.end));
        let scope = self.fresh("scope", used, &[]);
        let win = self.fresh("win", used, &[]);
        self.edit(
            chain.start,
            spans.start,
            format!("{ui}:Segment({{ Id = \"{id}\", Bar = \"{bar}\", Render = function({scope}, {win}) return "),
        );
        self.edit(spans.end, call.close.1, " end })");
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
                self.edit(spans.start, spans.start, format!("{ui}.Text({{ Text = "));
                self.edit(spans.end, spans.end, " })");
            }
            ArgKind::Table(items) => {
                self.edit(spans.start, spans.start, format!("{ui}.Row({{ Children = "));
                self.edit(spans.end, spans.end, " })");
                let mut left = false;
                for item in items {
                    if item.key.is_some() || item.computed {
                        left = true;
                        continue;
                    }
                    match &item.value.kind {
                        ArgKind::Str(_) => {
                            self.edit(
                                item.value.start,
                                item.value.start,
                                format!("{ui}.Text({{ Text = "),
                            );
                            self.edit(item.value.end, item.value.end, " })");
                        }
                        ArgKind::Table(span) => {
                            self.edit(item.value.start, item.value.start, format!("{ui}.Text("));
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
                self.edit(spans.start, spans.start, format!("{ui}.Row({{ Children = "));
                self.edit(spans.end, spans.end, " })");
                todo.push_str("; make the spans UI.Text nodes");
            }
        }
        self.todo(chain.start, todo);
    }

    /// A bare name: a command's `args`, or a handler's `ctx` passed on.
    fn bare(&mut self, start: usize, end: usize, name: &str) {
        let Some(s) = self.handler_at(start, name) else {
            return;
        };
        let var = &s.var;
        if s.args.as_deref() == Some(name) {
            self.edit(start, end, format!("{var}.Args"));
        } else if s.ctx.as_deref() == Some(name) {
            match s.kind {
                Kind::Invocation => {
                    self.edit(start, end, var.clone());
                    self.todo(
                        start,
                        format!("`{name}` (the v1 ctx) passed on is now the Invocation `{var}`: it has only Window, Session, Args and Row, so update the code that reads ctx.notify, ctx.session or ctx.window from it"),
                    );
                }
                Kind::Event => self.todo(
                    start,
                    format!("`{name}` (the v1 ctx) is gone: pass `{var}` instead"),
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
                let local = self.local(global);
                block.push_str(&format!("local {local} = h7:GetService(\"{global}\")\n"));
            }
        }
        if self.found.store {
            let (store, storage) = (self.local("defaultStore"), self.local("Storage"));
            block.push_str(&format!(
                "-- {TODO} v1 h7.store is one global store here: split it into typed stores or records\n\
                 local {store} = {storage}:GetStore(\"default\")\n"
            ));
        }
        if self.found.presence {
            let (conn, presence) = (self.local("discordPresence"), self.local("Presence"));
            block.push_str(&format!(
                "-- {TODO} pass AppId when the plugin has its own Discord app (its client_id setting)\n\
                 local {conn} = {presence}:Connect({{ Provider = \"discord\" }})\n"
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
        // above the edit or the long string its line is inside of.
        for (line, text) in &self.todos {
            let mut line = *line;
            loop {
                let inside = (kept.iter())
                    .find(|k| k.start < line && line < k.end)
                    .map(|k| k.start)
                    .or_else(|| self.in_long(line));
                match inside {
                    Some(at) => line = self.line_start(at),
                    None => break,
                }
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
        "size" => "read inv.Window.Size:Get() ({ Columns, Rows })",
        "list" | "popup" | "screen" | "pick" | "row" | "close" => {
            "rebuild it as a UI:Float or UI:Screen with UI.Table, columns copied over"
        }
        "label" => "use a label decoration",
        "notify" => "UI:Toast(window, ...) or UI:Notice(session, ...)",
        "session" => "use the session the signal or Invocation passes",
        "window" => "use inv.Window.Id (the window's number, as ctx.window was)",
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
            item: "string".into(),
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
                ("words".to_string(), setting("list", false, true)),
                (
                    "flags".to_string(),
                    Setting {
                        item: "bool".into(),
                        ..setting("list", false, false)
                    },
                ),
            ]
            .into(),
            taken: BTreeSet::new(),
            segments: 0,
            init: false,
            provides: false,
        }
    }

    fn run(src: &str) -> (String, Found) {
        rewrite(src, &plugin()).unwrap()
    }

    #[test]
    fn v1_event_fields_are_renamed_where_v2_has_them() {
        let (out, _) = run("h7.on(\"turn_ended\", function(event)\n  \
             print(event.session_id, event.is_error, event.duration_ms, event.usage)\nend)\n\
             h7.on(\"closed\", function(e)\n  busy[e.session_id] = nil\nend)\n\
             h7.on(\"ended\", function(e)\n  print(e.reason, e.session_id)\nend)\n\
             h7.on(\"notice\", function(n)\n  local function f(n) return n.text end\n  print(n.text, f(n))\nend)\n");
        assert!(
            out.contains("print(session.Id, event.IsError, event.DurationMs, event.usage)"),
            "{out}"
        );
        assert!(out.contains("busy[session.Id] = nil"), "{out}");
        assert!(out.contains("print(e, session.Id)"), "{out}");
        // An inner n is not the event.
        assert!(
            out.contains("return n.text end\n  print(n.Text, f(n))"),
            "{out}"
        );
        // Fields v2 does not name stay flagged.
        assert!(out.contains("`event` is now the TurnResult"), "{out}");
    }

    #[test]
    fn v1_approval_events_name_the_v2_signals() {
        let (out, _) = run("h7.on(\"approval_needed\", function(e) end)\n\
             h7.on(\"approval_cancelled\", function(e) end)\n");
        assert!(
            out.contains("the v1 event \"approval_needed\" is Approvals.Requested (Signal<PendingApproval>) in v2"),
            "{out}"
        );
        assert!(out.contains("keep the \"cancelled\" outcome"), "{out}");
        assert!(!out.contains("no v2 signal is"), "{out}");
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
        assert!(
            out.contains("TODO(migrate): Sessions:Get returns nil for an unknown id"),
            "{out}"
        );
    }

    #[test]
    fn a_forwarded_ctx_becomes_inv_with_a_todo() {
        let (out, _) = run("h7.command(\"wt\", \"Worktrees\", function(args, ctx)\n  \
             show(ctx, args)\nend)\n");
        assert!(out.contains("  show(inv, inv.Args)"), "{out}");
        assert!(
            out.contains("TODO(migrate): `ctx` (the v1 ctx) passed on is now the Invocation `inv`"),
            "{out}"
        );
    }

    #[test]
    fn meta_points_to_a_thread_store() {
        let (out, _) = run("local function f(s)\n  s:meta()\nend\n");
        assert!(out.contains("scope = \"thread\""), "{out}");
        assert!(!out.contains("Chat:Of"), "{out}");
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
            idents: Vec::new(),
            long: &[],
            varargs: &[],
            vararg_fns: &[],
            edits: Vec::new(),
            todos: BTreeSet::new(),
            scopes: Vec::new(),
            palettes: Vec::new(),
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
                "Exec:Run({ Program = \"gh\", Args = a, TimeoutMs = 300000, extra = 1 }):Then(function(r, ctx) end)"
            ),
            "{out}"
        );
        assert!(out.contains("spec fields not renamed: extra"));
        assert!(out.contains("Model:Complete({ Model = m, Prompt = p, MaxTokens = 20 })"));
        assert!(
            out.contains("Agents:Start({ Cwd = c, Prompt = p, Name = n }):Then(function(s) end)")
        );
        assert!(out.contains("(the started Session)"), "{out}");
    }

    #[test]
    fn v1_session_methods_get_a_todo_on_any_receiver() {
        let (out, _) = run(
            "local function f(s)\n  s:set_model(\"x\")\n  s:key()\nend\n\
             h7.command(\"a\", \"A\", function(args, ctx)\n  ctx.session:send(\"hi\")\nend)\n",
        );
        assert!(
            out.contains(
                "  -- TODO(migrate): if this is a v1 Session, :set_model is gone: v2 has :SetModel(model)"
            ),
            "{out}"
        );
        assert!(out.contains("if this is a v1 Session, :key is gone: v2 has no key"));
        assert!(out.contains("  inv.Session:send(\"hi\")"), "{out}");
        assert!(out.contains("the v1 session:send is gone: v2 has :Send(text)"));
        assert!(!out.contains("has no :send"));
    }

    #[test]
    fn timers_and_futures_get_their_v2_calls() {
        let (out, _) = run("local t = h7.after(10, function(ctx) end)\n\
             local u = h7.every(10, function() end)\nt:cancel()\nlocal v = f:await()\n");
        assert!(out.contains("local t = Tasks:Delay(10, function(ctx) end)"));
        assert!(out.contains("TODO(migrate): Tasks:Delay calls fn with no arguments"));
        assert!(!out.contains("Tasks:Every calls fn"), "{out}");
        assert!(out.contains("a v2 Timer has :Remove(), a Future :Cancel()"));
        assert!(out.contains("a v2 Future has :Await()"));
    }

    #[test]
    fn net_notify_and_presence_fields_are_renamed() {
        let (out, found) = run(
            "local a = h7.http.get(u, { headers = H, timeout_ms = 5 })\n\
             local b = h7.http.post(u, body)\n\
             local c = h7.http.request({ url = u, method = \"POST\", max_bytes = 1 })\n\
             h7.os.notify({ title = \"t\", body = \"b\" })\nh7.os.notify({ title = \"t\" })\n\
             h7.presence.set({ details = d, large_image = i, buttons = {} })\n",
        );
        assert!(out.contains("local a = Net:Get(u, H)"), "{out}");
        assert!(out.contains("options dropped: timeout_ms"));
        assert!(out.contains("local b = Net:Post(u, body)"));
        assert!(
            out.contains("Net:Request({ Url = u, Method = \"POST\", MaxBytes = 1 })"),
            "{out}"
        );
        assert!(!out.contains("fields with no v2 name: max_bytes"), "{out}");
        assert!(out.contains("Status, Headers, Body and :Json()"));
        assert!(
            out.contains("\nNotify:Send({ Title = \"t\", Body = \"b\" })"),
            "{out}"
        );
        assert!(out.contains("TODO(migrate): v2 requires Body\nNotify:Send({ Title = \"t\" })"));
        assert!(out.contains("discordPresence:Set({ Details = d, LargeImage = i, buttons = {} })"));
        assert!(out.contains("fields with no v2 name: buttons"));
        assert!(!out.contains("takes one spec table"));
        assert!(found.services.contains("net") && found.services.contains("notify"));
    }

    #[test]
    fn new_names_do_not_capture_existing_ones() {
        let (out, _) = run("local inv = load()\nlocal UI = 1\n\
             h7.command(\"a\", \"A\", function(args, ctx)\n  ctx.notify(#inv .. args)\nend)\n\
             h7.key(\"k\", \"K\", function(ctx)\n  local inv = {}\n  ctx.notify(\"x\")\nend)\n\
             h7.on(\"turn_ended\", function(e, ctx)\n  for _, session in ipairs(all) do\n    \
             print(session.id == ctx.session.id)\n  end\nend)\n");
        assert!(out.contains("local UI2 = h7:GetService(\"UI\")"), "{out}");
        assert!(
            out.contains("Run = function(inv2)\n  UI2:Toast(inv2.Window, #inv .. inv2.Args)"),
            "{out}"
        );
        assert!(
            out.contains("Run = function(inv2)\n  local inv = {}\n  UI2:Toast(inv2.Window, \"x\")")
        );
        assert!(out.contains("Connect(function(session2, e)"));
        assert!(out.contains("print(session.id == session2.id)"), "{out}");
    }

    #[test]
    fn long_strings_keep_their_text() {
        let src = "local s = [[\n--! permissions: run\n]]\nlocal t = [[\nabc]] .. h7.window()\n";
        let (out, found) = run(src);
        assert!(found.permissions.is_empty());
        assert!(
            out.contains("local s = [[\n--! permissions: run\n]]"),
            "{out}"
        );
        assert!(
            out.contains("-- TODO(migrate): h7.window has no mechanical v2 equivalent: see the v2 API reference\nlocal t = [[\nabc]]"),
            "{out}"
        );
    }

    #[test]
    fn window_ids_stay_numbers() {
        let (out, _) = run("h7.command(\"a\", \"A\", function(args, ctx)\n  \
             local w = ctx.window or 0\n  local n = ctx.window.name\nend)\n");
        assert!(out.contains("local w = inv.Window.Id or 0"), "{out}");
        assert!(out.contains("local n = inv.Window.name"));
        assert!(out.contains("ctx.window was the window's number"));
    }

    #[test]
    fn optional_settings_that_are_never_nil_get_a_todo() {
        let (out, _) = run("if h7.settings.words ~= nil then end\n");
        assert!(out.contains("Settings:List(\"words\"):Get() ~= nil"));
        assert!(out.contains("\"words\" is optional: v1 read nil while it was unset"));
    }

    #[test]
    fn ui_skeletons_and_store_aliases_declare_their_services() {
        let (out, found) =
            run("local store = h7.store\nlocal function f(ctx)\n  ctx.popup(\"p\", {})\nend\n");
        assert!(found.services.contains("ui") && found.services.contains("storage"));
        assert!(found.store);
        assert!(out.contains("local store = defaultStore"), "{out}");
        assert!(out.contains("local defaultStore = Storage:GetStore(\"default\")"));
        assert!(out.contains("store.get(k), .set, .delete and .keys are defaultStore:Get(k)"));
    }

    #[test]
    fn segment_ids_count_across_files() {
        let mut p = plugin();
        p.segments = 1;
        let (out, found) =
            rewrite("local function f(ctx)\n  ctx.status(\"x\")\nend\n", &p).unwrap();
        assert!(out.contains("Id = \"demo-2\""), "{out}");
        assert_eq!(found.segments, 1);
    }

    #[test]
    fn presence_calls_use_one_connection() {
        let (out, found) = run("h7.presence.set({ details = \"x\" })\nh7.presence.clear()\n");
        assert!(
            out.contains("local discordPresence = Presence:Connect({ Provider = \"discord\" })")
        );
        assert!(
            out.contains("discordPresence:Set({ Details = \"x\" })"),
            "{out}"
        );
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
        assert!(!out.contains("placement"), "{out}");

        let (out, _) =
            run("h7.on(\"turn_ended\", function(e, ctx)\n  ctx.status(spans, nil, where)\nend)\n");
        assert!(out.contains("Bar = \"status\""), "{out}");
        assert!(
            out.contains("ctx.status placement (where) dropped"),
            "{out}"
        );

        // A bracketed literal key is the same key.
        let (out, _) = run(
            "h7.on(\"turn_ended\", function(e, ctx)\n  ctx.status(\"x\", nil, { [\"slot\"] = \"top\" })\nend)\n",
        );
        assert!(out.contains("Bar = \"top\""), "{out}");
        assert!(!out.contains("computed slot"), "{out}");
    }

    #[test]
    fn a_const_h7_is_not_the_api() {
        let src = "const h7 = make()\nlocal t = h7.now_ms()\n";
        let (out, found) = run(src);
        assert!(found.services.is_empty(), "{out}");
        assert!(out.contains("h7 is a local name here"), "{out}");
        assert!(!out.contains("Tasks"), "{out}");
    }

    #[test]
    fn list_popup_and_screen_get_a_skeleton() {
        let (out, _) = run(
            "local function draw(ctx)\n  ctx.list(\"threads\", { title = \"threads\", columns = COLS, rows = rows })\n\
             ctx.screen(\"saver\", lines)\nend\n",
        );
        assert!(out.contains(
            "TODO(migrate): ctx.list: make it once as UI:Screen({ Id = \"threads\", Title = \"threads\", \
             Render = function(scope, win) return UI.Table({ Columns = COLS, Rows = rows, Empty = ..., Header = true }) end })"
        ), "{out}");
        assert!(out.contains("ctx.screen: make it once as UI:Screen({ Id = \"saver\""));
    }

    #[test]
    fn a_popup_list_is_a_float_and_its_columns_are_whole() {
        let columns = "{ { key = \"name\", title = \"Name\" }, { key = \"age\", title = \"Age\", align = \"right\" } }";
        let (out, _) = run(&format!(
            "local function draw(ctx)\n  ctx.list(\"plan\", {{ title = \"plan\", placement = \"popup\", width = 30, columns = {columns}, rows = rows }})\n\
             ctx.list(\"x\", {{ title = \"x\", placement = where, columns = C, rows = r }})\nend\n"
        ));
        assert!(
            out.contains(&format!(
                "ctx.list: make it once as UI:Float({{ Id = \"plan\", Title = \"plan\", Width = 30, \
                 Render = function(scope, win) return UI.Table({{ Columns = {columns}, Rows = rows,"
            )),
            "{out}"
        );
        assert!(
            out.contains("UI:Screen({ Id = \"x\", Title = \"x\", Render = function(scope, win) return UI.Table({ Columns = C, Rows = r, Empty = ..., Header = true }) end }) (a UI:Float with Width where its placement is \"popup\")"),
            "{out}"
        );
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
    fn nonstrict_and_nocheck_give_way_to_strict() {
        for mode in ["nonstrict", "nocheck"] {
            let (out, _) = run(&format!("--!{mode}\n-- hi\nlocal x = 1\n"));
            assert_eq!(
                out,
                format!(
                    "--!strict\n-- {TODO} this file was --!{mode}: v2 plugins are --!strict; fix the type errors it reports\n-- hi\nlocal x = 1\n"
                )
            );
        }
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
    fn an_idle_key_becomes_input_idle_with_its_delay() {
        let (out, found) = run(
            "h7.key(\"idle\", \"screensaver\", function(ctx)\n  draw(ctx)\nend, { after_ms = 300000 })\n",
        );
        assert!(
            out.contains("Input:Idle({ AfterMs = 300000, Run = function(inv)\n"),
            "{out}"
        );
        assert!(out.contains("  draw(inv)\nend })"), "{out}");
        assert!(found.keys.is_empty() && found.services.contains("input"));
        assert!(!out.contains("Input:Map"), "{out}");
        assert!(out.contains("passed on is now the Invocation"), "{out}");

        // v1 never fired an idle key whose after_ms was nil: it stays.
        for src in [
            "h7.key(\"idle\", \"x\", function() end)\n",
            "h7.key(\"idle\", \"x\", f, nil)\n",
            "h7.key(\"idle\", \"x\", f, { after_ms = nil })\n",
        ] {
            let (out, found) = run(src);
            assert!(out.contains(src), "{out}");
            assert!(
                out.contains("had no after_ms, so it never fired: delete it"),
                "{out}"
            );
            assert!(
                !out.contains("Input:Idle({") && !found.services.contains("input"),
                "{out}"
            );
        }
        for (src, from) in [
            ("h7.key(\"idle\", \"x\", f, opts)\n", "opts"),
            ("h7.key(\"idle\", \"x\", f, get())\n", "get()"),
        ] {
            let (out, _) = run(src);
            assert!(out.contains(src), "{out}");
            assert!(
                out.contains(&format!("after_ms comes from {from} and may be nil")),
                "{out}"
            );
            assert!(!out.contains("Input:Idle({"), "{out}");
        }
        let (out, _) = run("h7.key(\"idle\", \"x\", f, { [\"after_ms\"] = 5000 })\n");
        assert!(
            out.contains("Input:Idle({ AfterMs = 5000, Run = f })"),
            "{out}"
        );
        assert!(!out.contains("never fired"), "{out}");
    }

    #[test]
    fn a_key_with_after_ms_becomes_input_idle_not_a_binding() {
        // v1 fired it only after quiet time, never on a press.
        let (out, found) = run("h7.key(\"ctrl+n\", \"nudge\", f, { after_ms = 900 })\n");
        assert!(
            out.contains("Input:Idle({ AfterMs = 900, Run = f })"),
            "{out}"
        );
        assert!(!out.contains("Input:Map"), "{out}");
        assert!(found.keys.is_empty(), "{:?}", found.keys);
        // Other options are still a binding.
        let (out, found) = run("h7.key(\"ctrl+n\", \"nudge\", f, { hold = true })\n");
        assert!(out.contains("Input:Map({ Action = \"nudge\""), "{out}");
        assert!(found.keys.contains_key("nudge"));
    }

    #[test]
    fn on_options_are_dropped_with_a_todo() {
        let (out, _) = run(
            "h7.on(\"turn_ended\", function(e) end, { from_folders = true })\nh7.on(kind, f, o)\n",
        );
        assert!(
            out.contains("Sessions.TurnEnded:Connect(function(session, e) end)\n"),
            "{out}"
        );
        assert!(out.contains("h7.on options dropped ({ from_folders = true })"));
        assert!(out.contains("h7.on with a computed event"));
    }

    #[test]
    fn a_name_the_file_binds_is_not_the_api() {
        let src = "local function now(h7) return h7.now_ms() end\n\
                   local ctx = { status = function(x) end }\nctx.status(\"x\")\n\
                   for _, ctx in ipairs(all) do ctx.notify(\"x\") end\n";
        let (out, found) = run(src);
        let code: String = (out.lines())
            .filter(|l| !l.trim_start().starts_with("--"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(code, src, "the code is left as it was");
        assert!(found.services.is_empty());
        // But each use is marked.
        assert!(
            out.contains("-- TODO(migrate): h7 is a local name here: if it holds the v1 API, migrate h7.now_ms by hand\nlocal function now"),
            "{out}"
        );
        assert!(
            out.contains("migrate ctx.status by hand\nctx.status"),
            "{out}"
        );
        assert!(
            out.contains("migrate ctx.notify by hand\nfor _, ctx"),
            "{out}"
        );
        // A helper's ctx parameter is still the v1 ctx.
        let (out, _) = run("local function draw(ctx)\n  ctx.status(\"x\")\nend\n");
        assert!(out.contains("UI:Segment("), "{out}");
    }

    #[test]
    fn an_inner_handler_keeps_the_outer_parameters() {
        let (out, _) = run("h7.command(\"a\", \"A\", function(args, ctx)\n  \
             h7.on(\"turn_ended\", function(_, c)\n    print(args, ctx.session)\n  end)\nend)\n");
        assert!(
            out.contains("Connect(function(session)\n    print(inv.Args, inv.Session)\n  end)"),
            "{out}"
        );
    }

    #[test]
    fn a_future_method_on_the_call_is_renamed() {
        let (out, _) =
            run("local v = h7.spawn(f):await()\nh7.after(1, g):cancel()\nh7.spawn(f):on_done(h)\n");
        assert!(out.contains("local v = Tasks:Spawn(f):Await()"), "{out}");
        assert!(out.contains("Tasks:Delay(1, g):Remove()"), "{out}");
        assert!(out.contains("Tasks:Spawn(f):Then(h)"), "{out}");
        assert!(out.contains("a v2 Future's :Await gives (value, err)"));
    }

    #[test]
    fn calls_without_parentheses_are_rewritten() {
        let (out, found) = run(
            "h7.os.notify{ title = \"t\", body = \"b\" }\nh7.presence.set{ details = \"d\" }\n\
             local m = h7.require \"motion\"\nlocal w = h7.config \"plugins.demo.every\"\n\
             h7.command(\"a\", \"A\", function(args, ctx)\n  ctx.notify \"hi\"\nend)\n",
        );
        assert!(
            out.contains("Notify:Send{ Title = \"t\", Body = \"b\" }"),
            "{out}"
        );
        assert!(
            out.contains("discordPresence:Set{ Details = \"d\" }"),
            "{out}"
        );
        assert!(out.contains("local m = Plugins:Get(\"motion\")"), "{out}");
        assert!(
            out.contains("local w = Settings:Number(\"every\"):Get()"),
            "{out}"
        );
        assert!(
            out.contains("ctx.notify called without parentheses"),
            "{out}"
        );
        assert!(found.dependencies.contains("motion"));
        assert!(found.services.contains("notify") && found.services.contains("presence"));
        assert!(!out.contains("passed as a value"), "{out}");
    }

    #[test]
    fn theme_and_motion_use_the_theme_service() {
        let (out, found) =
            run("h7.theme(\"ember\", { fg = \"#cccccc\" })\nh7.motion({ tokens = t, fps = 60 })\n");
        assert!(
            out.contains("Theme:Register(\"ember\", { fg = \"#cccccc\" })"),
            "{out}"
        );
        assert!(
            out.contains("Theme:SetMotion({ Tokens = t, Fps = 60 })"),
            "{out}"
        );
        assert!(!out.contains("raw colour"), "{out}");
        assert!(out.contains("local Theme = h7:GetService(\"Theme\")"));
        assert!(found.scopes["theme"].contains("define"));
    }

    #[test]
    fn working_words_become_ui_set_working_words() {
        let (out, found) =
            run("h7.working_words(w, { every_ms = 900, style = s })\nh7.working_words(w)\n");
        assert!(
            out.contains("UI:SetWorkingWords(w, { EveryMs = 900, Anim = s })"),
            "{out}"
        );
        assert!(out.contains("UI:SetWorkingWords(w)\n"), "{out}");
        assert!(out.contains("v1 style is Anim now"), "{out}");
        assert!(!out.contains("no mechanical v2 equivalent"), "{out}");
        assert!(found.services.contains("ui"));
        assert!(found.lasting.contains("UI:SetWorkingWords"));
    }

    #[test]
    fn sessions_and_session_read_the_sessions_service() {
        let (out, found) = run("local all = h7.sessions()\nlocal one = h7.session(id)\n");
        assert!(out.contains("local all = Sessions.All:Get()\n"), "{out}");
        assert!(out.contains("local one = Sessions:Get(id)\n"), "{out}");
        assert!(
            out.contains("busy and waiting are session.State:Get()"),
            "{out}"
        );
        assert!(!out.contains("no mechanical v2 equivalent"), "{out}");
        assert!(out.contains("local Sessions = h7:GetService(\"Sessions\")"));
        assert!(found.scopes["sessions"].contains("read"));
    }

    #[test]
    fn lasting_calls_are_recorded() {
        let (_, found) = run("h7.theme(\"e\", {})\nh7.motion({ fps = 60 })\n\
             h7.key(\"idle\", \"rest\", function() end, { after_ms = 5000 })\n");
        assert_eq!(
            found.lasting,
            BTreeSet::from(["Input:Idle", "Theme:Register", "Theme:SetMotion"])
        );
        let (_, found) = run("h7.key(\"ctrl+t\", \"plan\", function() end)\n");
        assert!(found.lasting.is_empty());
    }

    #[test]
    fn an_assigned_setting_is_left_with_a_todo() {
        let (out, _) = run(
            "h7.settings.every = 5\nh7.settings.every ..= \"x\"\nlocal same = h7.settings.every == 5\n\
             h7.settings.every, x = 5, 2\nh7.settings.every --[[ c ]] = 6\n",
        );
        assert!(out.contains("h7.settings.every, x = 5, 2\n"), "{out}");
        assert!(out.contains("h7.settings.every --[[ c ]] = 6\n"), "{out}");
        assert!(out.contains("h7.settings.every = 5\n"), "{out}");
        assert!(out.contains("h7.settings.every ..= \"x\"\n"), "{out}");
        assert!(out.contains("h7.settings.every is assigned"), "{out}");
        assert!(
            out.contains("local same = Settings:Number(\"every\"):Get() == 5"),
            "{out}"
        );
        parse(&out).unwrap();
    }

    #[test]
    fn ctx_size_reads_the_window_size() {
        assert_eq!(
            ctx_hint("size"),
            "read inv.Window.Size:Get() ({ Columns, Rows })"
        );
    }

    #[test]
    fn typed_lists_and_other_plugins_get_a_todo() {
        let (out, _) = run("local f = h7.settings.flags\nlocal m = h7.require(\"motion\")\n");
        assert!(
            out.contains("local f = Settings:List(\"flags\"):Get()"),
            "{out}"
        );
        assert!(out.contains("\"flags\" is a list of bool: Settings:List gives strings"));
        assert!(out.contains("motion's exported functions run in its VM and return a Future"));
    }

    #[test]
    fn segment_parameters_do_not_capture_the_spans() {
        let (out, _) = run("local win = 1\nh7.on(\"turn_ended\", function(e, ctx)\n  \
             ctx.status({ tostring(win) })\nend)\n");
        assert!(
            out.contains("Render = function(scope, win2) return"),
            "{out}"
        );
    }

    #[test]
    fn a_computed_description_gets_a_todo() {
        let (out, found) = run("h7.command(\"a\", USAGE, function() end)\n");
        assert!(out.contains("a computed description: write it as description under [commands.a]"));
        assert_eq!(found.commands.get("a").map(String::as_str), Some(""));
    }

    #[test]
    fn background_ended_says_the_thread_is_not_the_starting_session() {
        let (out, _) =
            run("h7.on(\"background_ended\", function(e, ctx) ctx.notify(\"done\") end)\n");
        assert!(out.contains("UI:Notice(session, \"done\")"), "{out}");
        assert!(
            out.contains("Agents.BackgroundEnded passes the background thread itself"),
            "{out}"
        );
    }

    #[test]
    fn status_spans_with_outer_dots_are_left_alone() {
        let (out, _) = run(
            "local function draw(ctx, ...)\n  ctx.status({ ... })\nend\n\
             local function more(ctx)\n  ctx.status(pick(function(...) return ... end))\nend\n",
        );
        assert!(out.contains("  ctx.status({ ... })\n"), "{out}");
        assert!(
            out.contains("TODO(migrate): ctx.status uses ...: copy"),
            "{out}"
        );
        assert!(
            out.contains("Render = function(scope, win) return UI.Row({ Children = pick(function(...) return ... end) }) end })"),
            "{out}"
        );
    }

    #[test]
    fn a_local_require_is_not_used_for_modules() {
        let (out, _) = run(
            "local function load(require)\n  return h7.require(\"demo/util\")\nend\n\
             local u = h7.require(\"demo/util\")\n",
        );
        assert!(out.contains("return h7.require(\"demo/util\")"), "{out}");
        assert!(
            out.contains("TODO(migrate): require is a local name here"),
            "{out}"
        );
        assert!(out.contains("local u = require(\"./util\")"), "{out}");
    }

    #[test]
    fn a_bare_h7_read_gets_a_todo() {
        let (out, _) =
            run("local api = h7\nlocal t = api.now_ms()\nlocal function f(h7) return h7 end\n");
        assert_eq!(
            out.matches("TODO(migrate): the v1 h7 table used as a value")
                .count(),
            1,
            "{out}"
        );
        assert!(out.contains("table used as a value: the calls made through it are not migrated; call the v2 services (h7:GetService) by hand and declare them in plugin.toml\nlocal api = h7"), "{out}");
    }

    #[test]
    fn background_ended_needs_only_the_read_scope() {
        let (_, found) = run("h7.on(\"background_ended\", function(e) end)\n");
        assert_eq!(found.scopes["agents"], ["read"].into());
        let (_, found) = run("h7.agents.start({ cwd = c, prompt = p, name = n })\n");
        assert_eq!(found.scopes["agents"], ["start"].into());
    }

    #[test]
    fn variadic_handlers_keep_their_dots() {
        let (out, _) = run("h7.on(\"turn_ended\", function(...) print(...) end)\n\
             h7.command(\"a\", \"A\", function(...) print(...) end)\n");
        assert!(
            out.contains("Sessions.TurnEnded:Connect(function(session, ...) print(...) end)"),
            "{out}"
        );
        assert!(
            out.contains("Run = function(inv, ...) print(...) end })"),
            "{out}"
        );
        assert!(out.contains("v2 passes only the Invocation (inv), so ... is empty"));
        assert!(
            out.contains("Sessions.TurnEnded passes (Session, TurnResult): check what it reads")
        );
    }

    #[test]
    fn computed_api_reads_get_a_todo() {
        let (out, _) = run("local t = h7[\"now_ms\"]()\n\
             h7.command(\"a\", \"A\", function(args, ctx)\n  ctx[\"notify\"](args)\nend)\n");
        assert!(
            out.contains("-- TODO(migrate): h7 indexed with a computed key: migrate this v1 API access by hand\nlocal t"),
            "{out}"
        );
        assert!(
            out.contains(
                "  -- TODO(migrate): ctx indexed with a computed key: there is no ctx in v2"
            ),
            "{out}"
        );
    }

    #[test]
    fn the_approvals_hook_becomes_a_narrower() {
        let (out, found) = run("h7.approvals.on_request(function(req) return nil end)\n");
        assert!(
            out.contains("Approvals:Narrow(function(req) return nil end)"),
            "{out}"
        );
        assert!(out.contains("local Approvals = h7:GetService(\"Approvals\")"));
        assert!(out.contains("the verdict is nil (pass) or { Verdict = \"ask\" or \"deny\""));
        assert!(
            out.contains(
                "v1's request had input, cwd, mode, eligible and offer = { label, scopes }"
            )
        );
        assert!(out.contains("Tool (a ToolCall)"));
        assert!(!out.contains("lower case"));
        assert!(!out.contains("no mechanical v2 equivalent"), "{out}");
        assert_eq!(found.scopes["approvals"], ["narrow"].into());
    }

    #[test]
    fn an_approvals_hook_passed_as_a_value_keeps_its_scope_and_eager() {
        let (out, found) = run("local hook = h7.approvals.on_request\nhook(decide)\n");
        assert!(out.contains("call Approvals:Narrow instead"), "{out}");
        assert_eq!(found.scopes["approvals"], ["narrow"].into());
        let table: toml::Table =
            "schema = 2\nname = \"demo\"\n[load]\nlazy = true\nevents = [\"turn_ended\"]\n"
                .parse()
                .unwrap();
        let manifest = super::super::manifest::rewrite(&table, &found).unwrap();
        assert!(
            manifest.contains("approvals = { version = \"^2.0\", scopes = [\"narrow\"] }"),
            "{manifest}"
        );
        assert!(
            manifest.contains("eager = true") && !manifest.contains("eager = false"),
            "{manifest}"
        );
    }

    #[test]
    fn each_signal_gets_its_own_parameters() {
        let (out, _) =
            run("h7.on(\"closed\", function(e, ctx)\n  print(e.id, ctx.session.id)\nend)\n");
        assert!(
            out.contains("Sessions.Closed:Connect(function(session)\n"),
            "{out}"
        );
        assert!(
            out.contains("Sessions.Closed passes the session only: `e` (the v1 event) is gone"),
            "{out}"
        );
        let (out, _) = run("h7.on(\"tool_result\", function(e, ctx)\n  print(e.is_error)\nend)\n");
        assert!(
            out.contains("Sessions.ToolFinished:Connect(function(session, call, e)\n"),
            "{out}"
        );
        assert!(
            out.contains("passes (Session, ToolCall, ToolResult): `e` is now the ToolResult"),
            "{out}"
        );
        let (out, _) = run("h7.on(\"tool_result\", function(call, ctx) end)\n");
        assert!(
            out.contains("Sessions.ToolFinished:Connect(function(session, call2, call)"),
            "{out}"
        );
        let (out, _) = run("h7.on(\"user\", function(m) end)\nh7.on(\"opened\", f)\n");
        assert!(
            out.contains("Sessions.UserSent:Connect(function(session, m)"),
            "{out}"
        );
        assert!(out.contains("`m` is now the UserMessage"), "{out}");
        assert!(
            out.contains("Sessions.Opened passes (Session), not (event, ctx)"),
            "{out}"
        );
    }

    #[test]
    fn claude_hooks_point_to_backends_hook() {
        let (out, _) = run("h7.on(\"claude.pre_tool_use\", function(e) end)\n");
        assert!(out.contains("is Backends.Hook in v2"), "{out}");
        assert!(out.contains("scopes = [\"hooks\"]"), "{out}");
        assert!(!out.contains("Plugins:Get"), "{out}");
        assert!(!out.contains("bus"), "{out}");
    }

    #[test]
    fn raw_config_reads_get_a_default_todo() {
        let (out, _) =
            run("local n = h7.config(\"plugins.demo.every\")\nlocal m = h7.settings.every\n");
        assert!(out.contains("Settings:Number(\"every\"):Get()"), "{out}");
        assert_eq!(
            out.matches("h7.config read \"every\" raw").count(),
            1,
            "only the raw read: {out}"
        );
    }

    #[test]
    fn a_method_self_is_not_the_handlers() {
        let (out, _) = run("h7.command(\"x\", \"X\", function(args, self)\n  \
             local t = {}\n  function t:get() return self.notify end\n  self.notify(\"hi\")\nend)\n");
        assert!(
            out.contains("function t:get() return self.notify end"),
            "{out}"
        );
        assert!(!out.contains("  self.notify(\"hi\")"), "{out}");
    }

    #[test]
    fn exec_literal_timeouts_keep_the_v1_edges() {
        let (out, _) = run(
            "h7.run({ cmd = \"a\", timeout = 0 })\nh7.run({ cmd = \"b\", timeout = 900 })\n\
             h7.run({ cmd = \"c\", timeout = 1.5 })\nh7.run({ cmd = \"d\", timeout = -3 })\n\
             h7.run({ cmd = \"e\", timeout = inf })\n",
        );
        for (cmd, ms) in [
            ("a", "60000"),
            ("b", "600000"),
            ("c", "1500"),
            ("d", "60000"),
            ("e", "(inf or 60) * 1000"),
        ] {
            assert!(
                out.contains(&format!("Program = \"{cmd}\", TimeoutMs = {ms} }})")),
                "{cmd}: {out}"
            );
        }
        assert_eq!(out.matches("assumes 0 < x <= 600").count(), 1, "{out}");
    }

    #[test]
    fn exec_keeps_the_v1_timeout() {
        let (out, _) = run("h7.run({ cmd = \"gh\", timeout = opts.timeout }, f)\n\
             h7.run({ cmd = \"gh\" }, f)\nh7.run({ cmd = \"gh\", timeout = nil }, f)\nh7.run(spec, f)\n");
        assert!(
            out.contains("Exec:Run({ Program = \"gh\", TimeoutMs = (opts.timeout or 60) * 1000 })"),
            "{out}"
        );
        assert!(
            out.contains("Exec:Run({ TimeoutMs = 60000, Program = \"gh\" })"),
            "{out}"
        );
        assert!(
            out.contains("Exec:Run({ Program = \"gh\", TimeoutMs = 60000 })"),
            "{out}"
        );
        assert!(
            out.contains("its timeout (v1: seconds, default 60; v2: TimeoutMs, default 30000)")
        );
    }

    #[test]
    fn missing_required_spec_fields_get_a_todo() {
        let (out, _) = run("h7.agents.start({ prompt = p })\nh7.run({ args = a })\n");
        assert!(out.contains("v2 requires Cwd, Name"), "{out}");
        assert!(out.contains("v2 requires Program"), "{out}");
    }

    #[test]
    fn a_local_in_repeat_is_seen_by_until() {
        let (out, _) = run("h7.command(\"a\", \"A\", function(args)\n  \
             repeat local args = f() until args == nil\n  print(args)\nend)\n");
        assert!(
            out.contains("repeat local args = f() until args == nil"),
            "{out}"
        );
        assert!(out.contains("print(inv.Args)"), "{out}");
    }

    #[test]
    fn escaped_strings_are_read_as_values() {
        let (out, found) = run(
            "h7.command(\"hi\", \"Say \\\"hi\\\"\\n\", function() end)\n\
             h7.key(\"ctrl+b\", \"A \\\"b\\\"\", function() end)\n",
        );
        assert_eq!(found.commands["hi"], "Say \"hi\"\n");
        assert_eq!(found.keys["a_b"].1, "A \"b\"");
        assert!(out.contains("Description = \"Say \\\"hi\\\"\\n\""), "{out}");
    }

    #[test]
    fn a_bus_event_points_to_the_provider() {
        let (out, _) = run("h7.on(\"git.status\", function(p) end)\n");
        assert!(
            out.contains("the v1 bus event \"git.status\" is gone (v2 has no bus): read what git shares through Plugins:Get(\"git\")"),
            "{out}"
        );
    }

    #[test]
    fn a_chained_off_becomes_disconnect() {
        let (out, _) = run("h7.on(\"turn_ended\", f):off()\nh7.on(\"odd\", f):off()\n");
        assert!(
            out.contains("Sessions.TurnEnded:Connect(f):Disconnect()"),
            "{out}"
        );
        assert!(
            out.contains(":off is gone: a v2 signal's :Connect returns a Connection"),
            "{out}"
        );
    }

    #[test]
    fn init_that_returns_a_value_exports_it() {
        let plugin = Plugin {
            init: true,
            ..plugin()
        };
        let (out, found) = rewrite("local m = {}\nreturn m\n", &plugin).unwrap();
        assert!(found.exports);
        assert!(out.contains("Plugins:Export(value)"), "{out}");
        assert!(found.services.contains("plugins"));
        assert!(
            out.contains("local Plugins = h7:GetService(\"Plugins\")"),
            "{out}"
        );
        let (_, found) = run("local m = {}\nreturn m\n");
        assert!(!found.exports, "another module returns its table");

        // [exports.provides] with no return: Plugins:Export still needs
        // the service.
        let provider = Plugin {
            provides: true,
            ..plugin
        };
        let (out, found) = rewrite("local m = {}\n", &provider).unwrap();
        assert!(found.services.contains("plugins"));
        assert!(
            out.contains("local Plugins = h7:GetService(\"Plugins\")"),
            "{out}"
        );
    }

    #[test]
    fn a_conditional_return_in_init_exports_it() {
        let plugin = Plugin {
            init: true,
            ..plugin()
        };
        let src = "local function f() return 1 end\nif f() then\n  return { a = 1 }\nelse\n  return {}\nend\n";
        let (out, found) = rewrite(src, &plugin).unwrap();
        assert!(found.exports);
        assert!(
            out.contains("then\n  -- TODO(migrate): v1 handed this value"),
            "{out}"
        );
    }

    #[test]
    fn a_raw_colour_in_a_shorthand_call_gets_a_todo() {
        let (out, _) = run("local c = paint \"#ff8f40\"\n");
        assert!(out.contains("raw colour \"#ff8f40\""), "{out}");
    }

    #[test]
    fn code_that_does_not_parse_is_an_error() {
        assert!(rewrite("local x = ", &plugin()).is_err());
    }
}
