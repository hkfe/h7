//! The install and update prompts (spec §4.5, §9.2, §9.4): what a
//! registry plugin may do, in plain words, before it is installed or
//! updated. Nothing else asks: there are no runtime requests.
//!
//! The words come from the service catalogue (each service's `plain`
//! text and its scopes' texts, filled with the parameters the plugin
//! declares), and what a build declares comes from its `grants` in the
//! signed index ([`Grants`]):
//!
//! - basic services share one line;
//! - sensitive services get a line each, a row per scope, and the
//!   plugin's `why`;
//! - powerful services (and the `sessions.bypass` scope) get a line each,
//!   are marked, and always show in an update;
//! - a basic service declared with a named scope is shown like a
//!   sensitive one, as the scope asks for more than the basics;
//! - Secrets with no secret settings (its `settings` parameter, which
//!   the index lists, is empty) only scrubs text, so it is basic
//!   ([`SECRETS_SCRUB_ONLY`]); without the parameter it shows as usual;
//! - a scope or parameter the catalogue does not name gets a row of its
//!   own, so nothing a plugin declares is left out;
//! - tools declared `read_only` are offered as "Allow without asking";
//!   accepting writes ordinary user rules (plan M7.5).
//!
//! An update lists what changed since the installed version: added
//! services, scopes and parameters (`+`), removed ones (`-`), and what
//! each powerful service keeps, changed or not. Only an addition needs
//! the user's yes.
//!
//! The catalogue here is written by hand from `apis/*/service.toml`
//! until the generated registry (plan M1.3) replaces it.

use std::collections::{BTreeMap, BTreeSet};

use h7_manifest::printable;
use semver::Version;
use serde::{Deserialize, Serialize};

use super::keys::Tier;

/// How a service shows in the prompt (`apis.toml [sensitivity]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Sensitivity {
    Basic,
    Sensitive,
    Powerful,
}

/// A named scope of a service.
#[derive(Debug)]
pub struct Scope {
    pub name: &'static str,
    pub plain: &'static str,
    /// The scopes it grants too.
    pub implies: &'static [&'static str],
    /// Marked like a powerful service (`sessions.bypass`).
    pub powerful: bool,
}

/// A service, as the prompt needs it.
#[derive(Debug)]
pub struct Service {
    pub key: &'static str,
    pub name: &'static str,
    pub sensitivity: Sensitivity,
    /// What it does; `{param}` is filled with the declared values.
    pub plain: &'static str,
    pub scopes: &'static [Scope],
}

const fn scope(name: &'static str, plain: &'static str, implies: &'static [&'static str]) -> Scope {
    Scope {
        name,
        plain,
        implies,
        powerful: false,
    }
}

const fn service(
    key: &'static str,
    name: &'static str,
    sensitivity: Sensitivity,
    plain: &'static str,
    scopes: &'static [Scope],
) -> Service {
    Service {
        key,
        name,
        sensitivity,
        plain,
        scopes,
    }
}

use Sensitivity::{Basic, Powerful, Sensitive};

/// Every service, in `apis.toml` order (the order the prompt lists them).
pub const CATALOGUE: &[Service] = &[
    service(
        "ui",
        "UI",
        Basic,
        "Draws bars, panels, floats, screens and chat-row decorations in H7's windows",
        &[],
    ),
    service("input", "Input", Basic, "Adds commands and key maps", &[]),
    service(
        "theme",
        "Theme",
        Basic,
        "Reads the colour theme and motion settings",
        &[scope(
            "define",
            "Sets H7's colour palette and animation timings",
            &[],
        )],
    ),
    service(
        "sessions",
        "Sessions",
        Sensitive,
        "Sees your threads: their folder, model, state and what the agent does",
        &[
            scope(
                "read",
                "Sees your threads: their folder, model, state and what the agent does",
                &[],
            ),
            scope(
                "drive",
                "Sends messages to your threads, stops them and changes their model or mode",
                &["read"],
            ),
            Scope {
                name: "swap",
                plain: "Can change a thread's coding agent, which sends its conversation to the \
                        other agent's provider",
                implies: &["read"],
                powerful: true,
            },
            Scope {
                name: "bypass",
                plain: "Can turn approvals off for a thread (bypassPermissions)",
                implies: &["drive"],
                powerful: true,
            },
        ],
    ),
    service(
        "chat",
        "Chat",
        Sensitive,
        "Reads and names your chats",
        &[
            scope("read", "Reads your chats' names and their messages", &[]),
            scope("write", "Renames, pins and forks your chats", &["read"]),
        ],
    ),
    service("settings", "Settings", Basic, "Reads its own settings", &[]),
    service("storage", "Storage", Basic, "Keeps its own data", &[]),
    service("net", "Net", Sensitive, "Connects to {hosts}", &[]),
    service(
        "exec",
        "Exec",
        Powerful,
        "Runs these programs on your computer: {programs}",
        &[],
    ),
    service(
        "fs",
        "Fs",
        Sensitive,
        "Reads files in {read}; writes files in {write}",
        &[],
    ),
    service(
        "secrets",
        "Secrets",
        Sensitive,
        "Uses the secret settings you enter, sent only to the hosts each one lists",
        &[],
    ),
    service(
        "notify",
        "Notify",
        Sensitive,
        "Shows notifications from your operating system",
        &[],
    ),
    service(
        "presence",
        "Presence",
        Sensitive,
        "Shows what you do in H7 on your {providers} profile",
        &[],
    ),
    service(
        "clipboard",
        "Clipboard",
        Basic,
        "Copies text to your clipboard",
        &[scope(
            "read",
            "Reads your clipboard when you press a key it maps",
            &[],
        )],
    ),
    service(
        "plugins",
        "Plugins",
        Basic,
        "Uses the plugins it depends on",
        &[scope(
            "manage",
            "Installs, updates, removes and turns plugins on or off",
            &[],
        )],
    ),
    service(
        "tasks",
        "Tasks",
        Basic,
        "Runs timers and background tasks",
        &[],
    ),
    service("log", "Log", Basic, "Writes to its log", &[]),
    service(
        "agents",
        "Agents",
        Powerful,
        "Sees subagents and starts background threads",
        &[
            scope("read", "Sees your threads' subagents and what they do", &[]),
            scope(
                "start",
                "Starts new threads in the background, with your account",
                &["read"],
            ),
        ],
    ),
    service(
        "approvals",
        "Approvals",
        Powerful,
        "Sees tool approvals and can make H7 ask or refuse (never allow)",
        &[
            scope(
                "observe",
                "Sees the tool approvals your threads ask for",
                &[],
            ),
            scope(
                "narrow",
                "Can make H7 ask you, or refuse, before a tool runs (it can never allow one)",
                &["observe"],
            ),
        ],
    ),
    service(
        "history",
        "History",
        Powerful,
        "Reads the chats stored on this computer",
        &[
            scope(
                "usage",
                "Reads token counts and costs of your stored chats (no text)",
                &[],
            ),
            scope(
                "read",
                "Reads every stored chat on this computer, including its text",
                &["usage"],
            ),
        ],
    ),
    service(
        "model",
        "Model",
        Powerful,
        "Asks AI models questions with your account (it may cost you money or usage)",
        &[],
    ),
    service(
        "tools",
        "Tools",
        Powerful,
        "Gives the agent new tools: {tools}",
        &[],
    ),
    service(
        "prompt",
        "Prompt",
        Sensitive,
        "Adds context to your next message, shown as a chip you can open or remove",
        &[],
    ),
    service(
        "workspace",
        "Workspace",
        Basic,
        "Sees which folders and repositories your threads are in",
        &[],
    ),
    service(
        "git",
        "Git",
        Sensitive,
        "Reads the git status of your threads' folders",
        &[
            scope(
                "read",
                "Reads the git status, branches and worktrees of your threads' folders",
                &[],
            ),
            scope(
                "write",
                "Adds and removes git worktrees and branches, and fetches",
                &["read"],
            ),
        ],
    ),
    service(
        "backends",
        "Backends",
        Basic,
        "Sees which agent CLIs are available and what they can do",
        &[scope(
            "hooks",
            "Sees the raw hook events of the agent CLIs",
            &[],
        )],
    ),
    service(
        "windows",
        "Windows",
        Basic,
        "Sees which H7 windows are open and what they show",
        &[scope(
            "drive",
            "Switches a window to another thread, opens a subagent or puts text in its input",
            &[],
        )],
    ),
];

/// The catalogue entry for `key` (`net`, `Net`).
pub fn service_of(key: &str) -> Option<&'static Service> {
    CATALOGUE.iter().find(|s| s.key.eq_ignore_ascii_case(key))
}

/// What a build declares, as the index carries it (CI copies it from the
/// plugin's `plugin.toml`, plan M9.1): its services with their scopes,
/// parameters and reasons, and its tools.
///
/// Every string is the plugin's own, so parsing escapes control
/// characters: a newline or an escape code in a host or a tool name
/// cannot add rows to the prompt or drive the terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "RawGrants")]
pub struct Grants {
    /// By service key: `net`, `sessions`.
    #[serde(default)]
    pub services: BTreeMap<String, Grant>,
    /// By tool name.
    #[serde(default)]
    pub tools: BTreeMap<String, ToolDecl>,
}

/// [`Grants`] as the index carries it, before escaping.
#[derive(Deserialize)]
struct RawGrants {
    #[serde(default)]
    services: BTreeMap<String, Grant>,
    #[serde(default)]
    tools: BTreeMap<String, ToolDecl>,
}

impl From<RawGrants> for Grants {
    fn from(raw: RawGrants) -> Grants {
        let all = |list: Vec<String>| list.iter().map(|t| printable(t)).collect::<Vec<_>>();
        let services = (raw.services.into_iter())
            .map(|(key, g)| {
                let grant = Grant {
                    scopes: all(g.scopes),
                    params: (g.params.into_iter())
                        .map(|(k, v)| (printable(&k), all(v)))
                        .collect(),
                    why: g.why.map(|w| printable(&w)),
                };
                (printable(&key), grant)
            })
            .collect();
        let tools = (raw.tools.into_iter())
            .map(|(name, t)| (printable(&name), t))
            .collect();
        Grants { services, tools }
    }
}

/// One declared service.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Grant {
    /// Named scopes: `["read"]`.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Parameters: `{ "hosts": ["api.github.com"] }`.
    #[serde(default)]
    pub params: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub why: Option<String>,
}

/// One declared tool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ToolDecl {
    #[serde(default)]
    pub read_only: bool,
}

/// An install or an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Install,
    Update,
}

/// How a line relates to the installed version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    /// Unchanged (an update shows only powerful ones), or an install.
    Same,
    Added,
    Removed,
}

/// One line of a plugin's part: a service, or the basic services.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    /// The service's name; empty for the basic line.
    pub service: String,
    /// What it may do: one row per scope, or one row.
    pub rows: Vec<String>,
    pub why: Option<String>,
    pub sensitivity: Sensitivity,
    pub change: Change,
}

/// One plugin in the prompt: the one asked for first, then what it needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    pub name: String,
    pub version: Version,
    /// The installed version, for an update.
    pub from: Option<Version>,
    /// None: a local folder, not from the registry.
    pub tier: Option<Tier>,
    /// Asked for, not only needed by the one asked for.
    pub explicit: bool,
    pub lines: Vec<Line>,
    /// Read-only tools offered to allow without asking (new ones only, in
    /// an update).
    pub read_only: Vec<String>,
}

/// The prompt: shown by the TUI's prompt card, and as text by `h7 plugin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Prompt {
    pub kind: Kind,
    pub parts: Vec<Part>,
    /// The user must say yes: an install, or an update that adds anything.
    pub needed: bool,
    /// The builds it asks about. An install made after it must find the
    /// same prompt, these builds included (`Engine::install_asked`).
    #[serde(skip)]
    pub asked: Vec<Asked>,
}

/// A build a prompt asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub name: String,
    pub version: Version,
    pub sha256: String,
}

/// One plugin to prompt for: what it will be, and what it was.
pub struct Plan<'a> {
    pub name: &'a str,
    pub version: &'a Version,
    pub tier: Option<Tier>,
    pub grants: &'a Grants,
    pub explicit: bool,
    /// The installed version and its grants. Grants are None when the
    /// index no longer has that version: everything then shows as added.
    pub from: Option<(&'a Version, Option<&'a Grants>)>,
}

/// The prompt for `plans`; the explicit plugins come first.
pub fn prompt(kind: Kind, plans: &[Plan]) -> Prompt {
    let mut parts: Vec<Part> = plans.iter().map(part).collect();
    parts.sort_by_key(|p| !p.explicit);
    let needed = kind == Kind::Install
        || parts.iter().any(|p| {
            p.from.is_none()
                || !p.read_only.is_empty()
                || p.lines.iter().any(|l| l.change == Change::Added)
        });
    Prompt {
        kind,
        parts,
        needed,
        asked: Vec::new(),
    }
}

fn part(plan: &Plan) -> Part {
    let empty = Grants::default();
    let (lines, read_only) = match plan.from {
        None => (lines_for(plan.grants, Change::Same), read_only(plan.grants)),
        Some((_, old)) => {
            let old = old.unwrap_or(&empty);
            let was: BTreeSet<String> = read_only(old).into_iter().collect();
            let fresh = (read_only(plan.grants).into_iter())
                .filter(|t| !was.contains(t))
                .collect();
            (diff(old, plan.grants), fresh)
        }
    };
    Part {
        name: plan.name.to_string(),
        version: plan.version.clone(),
        from: plan.from.map(|(v, _)| v.clone()),
        tier: plan.tier,
        explicit: plan.explicit,
        lines,
        read_only,
    }
}

fn read_only(grants: &Grants) -> Vec<String> {
    if !grants
        .services
        .keys()
        .any(|k| k.eq_ignore_ascii_case("tools"))
    {
        return Vec::new();
    }
    (grants.tools.iter())
        .filter(|(_, t)| t.read_only)
        .map(|(n, _)| n.clone())
        .collect()
}

/// A service's effective scopes: the declared ones and what they imply.
fn effective(svc: Option<&Service>, declared: &[String]) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    let mut todo: Vec<String> = declared.to_vec();
    while let Some(s) = todo.pop() {
        if out.insert(s.clone())
            && let Some(sc) = svc.and_then(|v| v.scopes.iter().find(|x| x.name == s))
        {
            todo.extend(sc.implies.iter().map(|i| i.to_string()));
        }
    }
    out
}

/// A declared service as the prompt sees it: effective scopes and
/// parameters (Tools' `tools` also holds every `[tools.*]` name).
#[derive(Clone)]
struct Seen<'a> {
    key: &'a str,
    svc: Option<&'static Service>,
    scopes: BTreeSet<String>,
    params: BTreeMap<String, BTreeSet<String>>,
    why: Option<&'a str>,
}

fn seen<'a>(grants: &'a Grants) -> Vec<Seen<'a>> {
    let mut out: Vec<Seen> = (grants.services.iter())
        .map(|(key, g)| {
            let svc = service_of(key);
            let mut params: BTreeMap<String, BTreeSet<String>> = (g.params.iter())
                .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
                .collect();
            // Every tool in `[tools.*]` shows, even when the build also
            // declares a `tools` value that names fewer.
            if svc.is_some_and(|s| s.key == "tools") {
                (params.entry("tools".into()).or_default()).extend(grants.tools.keys().cloned());
            }
            Seen {
                key,
                svc,
                scopes: effective(svc, &g.scopes),
                params,
                why: g.why.as_deref().filter(|w| !w.trim().is_empty()),
            }
        })
        .collect();
    out.sort_by_key(|s| position(s.svc));
    out
}

fn position(svc: Option<&Service>) -> usize {
    svc.and_then(|s| CATALOGUE.iter().position(|c| c.key == s.key))
        .unwrap_or(CATALOGUE.len())
}

/// The prompt's lines for everything `grants` declares.
fn lines_for(grants: &Grants, change: Change) -> Vec<Line> {
    lines(&seen(grants), change, |_| true)
}

/// Lines for `items`: the basic ones together first, then one each.
fn lines(items: &[Seen], change: Change, keep: impl Fn(&Line) -> bool) -> Vec<Line> {
    let mut basic: Vec<String> = Vec::new();
    let mut out: Vec<Line> = Vec::new();
    for item in items {
        let line = line_of(item, change);
        if line.sensitivity == Basic {
            basic.extend(line.rows);
        } else if keep(&line) {
            out.push(line);
        }
    }
    if !basic.is_empty() {
        let joined = (basic.iter().enumerate())
            .map(|(i, r)| if i == 0 { r.clone() } else { lower_first(r) })
            .collect::<Vec<_>>()
            .join("; ");
        out.insert(
            0,
            Line {
                service: String::new(),
                rows: vec![joined],
                why: None,
                sensitivity: Basic,
                change,
            },
        );
    }
    out
}

/// One row per parameter `named` does not cover: it must not vanish
/// from the prompt (`net { host = [...] }`).
fn unknown_params(params: &BTreeMap<String, BTreeSet<String>>, named: &[String]) -> Vec<String> {
    (params.iter())
        .filter(|(k, v)| !v.is_empty() && !named.contains(k))
        .map(|(k, v)| {
            let values = v.iter().map(|x| show_value(x)).collect::<Vec<_>>();
            format!(
                "{k}: {} (a parameter this H7 does not know)",
                values.join(", ")
            )
        })
        .collect()
}

/// What Secrets does for a plugin with no secret settings.
pub const SECRETS_SCRUB_ONLY: &str = "Takes names, paths and keys out of text";

fn line_of(item: &Seen, change: Change) -> Line {
    let Some(svc) = item.svc else {
        // Its scopes and parameters still show, so an update that only
        // changes them is not a bare "does not know".
        let mut rows = vec!["A service this H7 does not know".to_string()];
        rows.extend((item.scopes.iter()).map(|s| format!("{s}: a scope this H7 does not know")));
        rows.extend(unknown_params(&item.params, &[]));
        return Line {
            service: item.key.to_string(),
            rows,
            why: item.why.map(str::to_string),
            sensitivity: Sensitive,
            change,
        };
    };
    // Secrets for a plugin with no secret settings: Redact and NamesIn,
    // on the machine. The consent record agrees (consent::needs_consent_in).
    if svc.key == "secrets"
        && item.scopes.is_empty()
        && (item.params.get("settings")).is_some_and(BTreeSet::is_empty)
    {
        let mut rows = vec![SECRETS_SCRUB_ONLY.to_string()];
        rows.extend(unknown_params(&item.params, &["settings".to_string()]));
        let sensitivity = if rows.len() > 1 { Sensitive } else { Basic };
        return Line {
            service: svc.name.to_string(),
            rows,
            why: item.why.map(str::to_string),
            sensitivity,
            change,
        };
    }
    let mut sensitivity = svc.sensitivity;
    let mut named = placeholders(svc.plain);
    if svc.key == "secrets" {
        // The index's list of its secret settings, not the plugin's own.
        named.push("settings".to_string());
    }
    let filled = (named.iter()).any(|n| item.params.get(n).is_some_and(|v| !v.is_empty()));
    let unknown_params = unknown_params(&item.params, &named);
    let mut rows: Vec<String> = Vec::new();
    if item.scopes.is_empty() {
        // "Connects to nothing" says nothing when only an unknown
        // parameter was declared.
        if filled || named.is_empty() || unknown_params.is_empty() {
            rows.push(fill(svc.plain, &item.params));
        }
    } else {
        if sensitivity == Basic {
            sensitivity = Sensitive;
        }
        if filled {
            rows.push(fill(svc.plain, &item.params));
        }
        for sc in svc.scopes.iter().filter(|s| item.scopes.contains(s.name)) {
            if sc.powerful {
                sensitivity = Powerful;
            }
            rows.push(sc.plain.to_string());
        }
        for unknown in (item.scopes.iter()).filter(|s| !svc.scopes.iter().any(|x| x.name == *s)) {
            rows.push(format!("{unknown}: a scope this H7 does not know"));
        }
    }
    if !unknown_params.is_empty() && sensitivity == Basic {
        sensitivity = Sensitive;
    }
    rows.extend(unknown_params);
    Line {
        service: svc.name.to_string(),
        rows,
        why: item.why.map(str::to_string),
        sensitivity,
        change,
    }
}

/// `plain` with `{param}` filled. A `; `-separated clause whose
/// parameters are all empty is left out: Fs with only `read` paths reads
/// "Reads files in $workspace".
fn fill(plain: &str, params: &BTreeMap<String, BTreeSet<String>>) -> String {
    let value = |name: &str| -> Option<String> {
        let values = params.get(name).filter(|v| !v.is_empty())?;
        Some(
            values
                .iter()
                .map(|v| show_value(v))
                .collect::<Vec<_>>()
                .join(", "),
        )
    };
    let clauses: Vec<String> = (plain.split("; "))
        .filter_map(|clause| {
            let names = placeholders(clause);
            if !names.is_empty() && names.iter().all(|n| value(n).is_none()) {
                return None;
            }
            let mut text = clause.to_string();
            for n in &names {
                let v = value(n).unwrap_or_else(|| "nothing".into());
                text = text.replace(&format!("{{{n}}}"), &v);
            }
            Some(text)
        })
        .collect();
    if clauses.is_empty() {
        // Every parameter is empty: say so rather than show nothing.
        let mut text = plain.to_string();
        for n in placeholders(plain) {
            text = text.replace(&format!("{{{n}}}"), "nothing");
        }
        return text;
    }
    (clauses.iter().enumerate())
        .map(|(i, c)| if i == 0 { upper_first(c) } else { c.clone() })
        .collect::<Vec<_>>()
        .join("; ")
}

fn placeholders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        out.push(rest[start + 1..start + len].to_string());
        rest = &rest[start + len + 1..];
    }
    out
}

/// A parameter value in plain words: Fs path tokens are spelled out.
fn show_value(value: &str) -> String {
    match value {
        "$workspace" => "your threads' folders".into(),
        "$data" => "its own data folder".into(),
        "$home" => "your home folder".into(),
        _ => match value.strip_prefix("$home/") {
            Some(rest) => format!("~/{rest}"),
            None => value.to_string(),
        },
    }
}

fn upper_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        // "H7's" and "UI" keep their capitals.
        Some(c) if chars.clone().next().is_some_and(|n| n.is_lowercase()) => {
            c.to_lowercase().chain(chars).collect()
        }
        _ => text.to_string(),
    }
}

/// What changed from `old` to `new`: added and removed services, scopes
/// and parameter values, then the powerful services kept as they were.
fn diff(old: &Grants, new: &Grants) -> Vec<Line> {
    let before = seen(old);
    let after = seen(new);
    let find = |list: &[Seen], key: &str| -> Option<usize> {
        list.iter().position(|s| s.key.eq_ignore_ascii_case(key))
    };
    let powerful = |s: &Seen| line_of(s, Change::Same).sensitivity == Powerful;
    let mut added: Vec<Seen> = Vec::new();
    let mut removed: Vec<Seen> = Vec::new();
    let mut kept: Vec<Seen> = Vec::new();
    for a in &after {
        match find(&before, a.key) {
            None => added.push(a.clone()),
            Some(i) => {
                let b = &before[i];
                let (plus, minus) = (minus(a, b), minus(b, a));
                let changed = plus.is_some() || minus.is_some();
                if let Some(p) = plus {
                    added.push(p);
                }
                if let Some(m) = minus {
                    removed.push(m);
                }
                // A powerful service shows what it keeps, even when it
                // widens or narrows: [read, start] -> [read] still reads.
                if !powerful(a) && !powerful(b) {
                    continue;
                }
                if !changed {
                    kept.push(a.clone());
                } else if let Some(c) = common(a, b) {
                    kept.push(c);
                }
            }
        }
    }
    for b in &before {
        if find(&after, b.key).is_none() {
            removed.push(b.clone());
        }
    }
    let mut out = lines(&added, Change::Added, |_| true);
    out.extend(lines(&removed, Change::Removed, |_| true));
    // Powerful services always show; a basic line is dropped.
    out.extend(
        lines(&kept, Change::Same, |_| true)
            .into_iter()
            .filter(|l| !l.service.is_empty()),
    );
    out
}

/// What `a` and `b` both have, as a service of its own; None when they
/// share no scope or parameter value.
fn common<'a>(a: &Seen<'a>, b: &Seen<'a>) -> Option<Seen<'a>> {
    let scopes: BTreeSet<String> = a.scopes.intersection(&b.scopes).cloned().collect();
    let params: BTreeMap<String, BTreeSet<String>> = (a.params.iter())
        .filter_map(|(k, v)| {
            let both: BTreeSet<String> = v.intersection(b.params.get(k)?).cloned().collect();
            (!both.is_empty()).then(|| (k.clone(), both))
        })
        .collect();
    if scopes.is_empty() && params.is_empty() {
        return None;
    }
    Some(Seen {
        key: a.key,
        svc: a.svc,
        scopes,
        params,
        why: a.why,
    })
}

/// What `a` has that `b` does not, as a service of its own; None when
/// nothing.
fn minus<'a>(a: &Seen<'a>, b: &Seen<'a>) -> Option<Seen<'a>> {
    let scopes: BTreeSet<String> = a.scopes.difference(&b.scopes).cloned().collect();
    let params: BTreeMap<String, BTreeSet<String>> = (a.params.iter())
        .map(|(k, v)| {
            let had = b.params.get(k).cloned().unwrap_or_default();
            (
                k.clone(),
                v.difference(&had).cloned().collect::<BTreeSet<_>>(),
            )
        })
        .filter(|(_, v)| !v.is_empty())
        .collect();
    if scopes.is_empty() && params.is_empty() {
        return None;
    }
    Some(Seen {
        key: a.key,
        svc: a.svc,
        scopes,
        params,
        why: a.why,
    })
}

impl Prompt {
    /// The prompt as text, `allow_read_only` the read-only tools offer's
    /// box. Every line of a part shares one name column.
    pub fn text(&self, allow_read_only: bool) -> String {
        let named = |l: &Line| -> String {
            match (l.service.as_str(), l.sensitivity) {
                ("", _) => String::new(),
                (s, Powerful) => format!("{s} (powerful)"),
                (s, _) => s.to_string(),
            }
        };
        let column = (self.parts.iter())
            .flat_map(|p| &p.lines)
            .map(|l| named(l).chars().count())
            .max()
            .unwrap_or(0)
            + 3;
        let mut out = String::new();
        for (i, part) in self.parts.iter().enumerate() {
            // An update's lines say what changed.
            let marks = part.from.is_some();
            let head = head(self.kind, part, i == 0, self.parts.first());
            out.push_str(&format!("  {head}\n"));
            let indent = "    ";
            for line in &part.lines {
                let mark = match (marks, line.change) {
                    (false, _) => "",
                    (true, Change::Added) => "+ ",
                    (true, Change::Removed) => "- ",
                    (true, Change::Same) => "  ",
                };
                if line.service.is_empty() {
                    out.push_str(&format!(
                        "{indent}{mark}Basic: {}\n",
                        lower_first(&line.rows[0])
                    ));
                    continue;
                }
                let name = named(line);
                let pad = " ".repeat(column - name.chars().count());
                let blank = " ".repeat(column + mark.len());
                for (r, row) in line.rows.iter().enumerate() {
                    if r == 0 {
                        out.push_str(&format!("{indent}{mark}{name}{pad}{row}\n"));
                    } else {
                        out.push_str(&format!("{indent}{blank}{row}\n"));
                    }
                }
                if let Some(why) = &line.why {
                    // Already escaped when the grants were parsed.
                    out.push_str(&format!("{indent}{blank}why: \"{why}\"\n"));
                }
            }
            if marks && !part.lines.iter().any(|l| l.change == Change::Added) {
                out.push_str(&format!("{indent}No new permissions\n"));
            } else if part.lines.is_empty() {
                out.push_str(&format!("{indent}Asks for nothing\n"));
            }
            if !part.read_only.is_empty() {
                let check = if allow_read_only { "x" } else { " " };
                out.push_str(&format!(
                    "{indent}Allow without asking: {} [{check}]\n",
                    part.read_only.join(", ")
                ));
            }
        }
        let verb = match self.kind {
            Kind::Install => "install",
            Kind::Update => "update",
        };
        let toggle = if self.parts.iter().any(|p| !p.read_only.is_empty()) {
            "   [space] allow without asking"
        } else {
            ""
        };
        out.push_str(&format!("  [enter] {verb}{toggle}   [esc] cancel\n"));
        out
    }
}

/// A part's first line: the question for the first, "Also ..." after.
fn head(kind: Kind, part: &Part, first: bool, asked: Option<&Part>) -> String {
    let tier = match part.tier {
        Some(Tier::Official) => "Official".to_string(),
        Some(Tier::Verified) => "Verified".to_string(),
        Some(Tier::Community) => "Community".to_string(),
        None => "unverified: not from the registry".to_string(),
    };
    let version = match &part.from {
        Some(from) => format!("{from} → {}", part.version),
        None => part.version.to_string(),
    };
    if first {
        let verb = match kind {
            Kind::Install => "Install",
            Kind::Update => "Update",
        };
        return format!("{verb} {} {version} ({tier})?", part.name);
    }
    let verb = if part.from.is_some() {
        "updates"
    } else {
        "installs"
    };
    let asked = asked.map(|a| a.name.as_str()).unwrap_or_default();
    format!("Also {verb} {} {version} ({tier}), for {asked}:", part.name)
}

/// `Permission` in `apis/plugins/Plugins.d.luau`: one line of the install
/// prompt, for a plugin's detail page (`Plugins:Detail`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Permission {
    /// The service's manifest key (`git`), or `basic` for the line the
    /// basic services share.
    pub service: String,
    /// Its scopes and parameters as declared (`read`, `net.hosts`); for
    /// the basic line, the keys of the services in it.
    pub scopes: Vec<String>,
    /// In plain words, as the prompt says it.
    pub text: String,
    pub sensitivity: Sensitivity,
}

/// How a permission differs between two versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Delta {
    Added,
    Removed,
    Changed,
}

/// `PermissionChange`: a permission added, removed or changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct PermissionChange {
    pub change: Delta,
    pub permission: Permission,
}

/// What `grants` may do, one [`Permission`] per prompt line: the basic
/// services together first, then one per other service, in the
/// catalogue's order.
pub fn permissions(grants: &Grants) -> Vec<Permission> {
    let (mut basic_rows, mut basic_keys) = (Vec::new(), Vec::new());
    let mut out = Vec::new();
    for item in seen(grants) {
        let line = line_of(&item, Change::Same);
        let key = item.svc.map_or(item.key, |s| s.key).to_string();
        if line.sensitivity == Basic {
            basic_rows.extend(line.rows);
            basic_keys.push(key);
            continue;
        }
        let mut scopes: Vec<String> = (grants.services.get(item.key))
            .map(|g| g.scopes.clone())
            .unwrap_or_default();
        scopes.extend(
            (item.params.iter())
                .filter(|(_, v)| !v.is_empty())
                .map(|(param, _)| format!("{key}.{param}")),
        );
        out.push(Permission {
            service: key,
            scopes,
            text: line.rows.join("; "),
            sensitivity: line.sensitivity,
        });
    }
    if !basic_rows.is_empty() {
        let text = (basic_rows.iter().enumerate())
            .map(|(i, r)| if i == 0 { r.clone() } else { lower_first(r) })
            .collect::<Vec<_>>()
            .join("; ");
        out.insert(
            0,
            Permission {
                service: "basic".into(),
                scopes: basic_keys,
                text,
                sensitivity: Basic,
            },
        );
    }
    out
}

/// What changed from `old` to `new`, by service: added and changed ones
/// in `new`'s order, then the removed ones in `old`'s.
pub fn permission_diff(old: &[Permission], new: &[Permission]) -> Vec<PermissionChange> {
    let mut out = Vec::new();
    for n in new {
        let change = match old.iter().find(|o| o.service == n.service) {
            None => Delta::Added,
            Some(o) if o != n => Delta::Changed,
            Some(_) => continue,
        };
        out.push(PermissionChange {
            change,
            permission: n.clone(),
        });
    }
    for o in old
        .iter()
        .filter(|o| !new.iter().any(|n| n.service == o.service))
    {
        out.push(PermissionChange {
            change: Delta::Removed,
            permission: o.clone(),
        });
    }
    out
}

#[cfg(test)]
mod tests;
