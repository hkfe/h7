//! Markdown docs: an index, one page per service (its calls, events,
//! remotes, nodes, actions, types and errors) and every permission, all
//! under `--out`. Two outputs are committed instead. The reference page of
//! every error code is at `docs/errors.md` (error codes spec 13), and
//! `--errors-page` writes it. The plugin author reference ([`reference`]),
//! an index, a page per service a plugin can use, the thread events page
//! and the error classes page, is under `docs/plugins/api`. Generated from
//! the same IR as the code, so they cannot drift.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use h7_errors_model::{Class, Fixer, Retry, Severity, Show, Word};
use heck::ToUpperCamelCase;

use crate::emit::dluau::{self, THREAD_EVENTS};
use crate::emit::rust_grants::{methods, param_kind};
use crate::emit::{HEADER_LINE, OutFile, first_line, log_kind, summary};
use crate::errlock::{ErrorsLock, release};
use crate::ir::{
    Area, CORE_AREA, ErrorInfo, Ir, LEGACY_TOOLS, Message, Origin, Requires, Service, Stability,
};
use crate::model::{
    CallStatus, Coalesce, Combine, Consent, Direction, Isolation, Level, RemoteKind, Visibility,
    WorkspaceAccess,
};

pub fn emit(ir: &Ir) -> Vec<OutFile> {
    let mut out = vec![OutFile {
        path: "docs/index.md".to_string(),
        contents: index(ir),
    }];
    for s in &ir.services {
        out.push(OutFile {
            path: format!("docs/{}.md", s.key),
            contents: service(ir, s),
        });
    }
    out.push(OutFile {
        path: "docs/permissions.md".to_string(),
        contents: permissions(ir),
    });
    out
}

fn head(title: &str) -> String {
    format!("<!-- {HEADER_LINE} -->\n\n# {title}\n\n")
}

fn cell(s: &str) -> String {
    s.trim().replace('|', "\\|").replace('\n', " ")
}

fn vis(v: Visibility) -> &'static str {
    match v {
        Visibility::Replicated => "replicated",
        Visibility::ServerOnly => "server-only",
    }
}

fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn workspace(w: WorkspaceAccess) -> &'static str {
    match w {
        WorkspaceAccess::None => "none",
        WorkspaceAccess::Read => "read",
        WorkspaceAccess::Write => "write",
    }
}

fn fields_text(s: &Service, m: &Message) -> String {
    if m.fields.is_empty() {
        return "none".to_string();
    }
    m.fields
        .iter()
        .map(|f| {
            let secret = if f.secret { " (secret)" } else { "" };
            format!("`{}: {}`{secret}", f.name, f.ty.display_in(&s.key))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn needs(r: &Requires) -> String {
    let mut v = vec![format!("`{}`", r.tool)];
    match r.workspace {
        WorkspaceAccess::None => {}
        WorkspaceAccess::Read => v.push("workspace read".to_string()),
        WorkspaceAccess::Write => v.push("workspace write".to_string()),
    }
    if r.tokens {
        v.push("tokens".to_string());
    }
    if r.wall_clock {
        v.push("wall clock".to_string());
    }
    if r.spawns {
        v.push("spawns".to_string());
    }
    if r.isolation != Isolation::I4 {
        v.push(format!("isolation {}", isolation(r.isolation)));
    }
    v.join(", ")
}

/// A `### name` heading and its doc paragraph; the paragraph is left out
/// when the doc is empty, so it never renders as an empty block.
fn doc_section(o: &mut String, name: &str, doc: &str) {
    let _ = writeln!(o, "### {name}\n");
    let doc = doc.trim();
    if !doc.is_empty() {
        let _ = writeln!(o, "{doc}\n");
    }
}

/// `doc` with a line that marks a call, event or hook point that is not
/// plain stable (plugin API v3 spec 16.5): its level, the release it came
/// in when the schema says, and its deprecation. A plain one is unchanged.
fn marked(doc: &str, st: &Stability) -> String {
    let mut marks = Vec::new();
    match st.level {
        Level::Stable => {}
        Level::Proposed => marks.push(
            "Proposed: only a dev plugin may use it, and the registry refuses a plugin that does."
                .to_string(),
        ),
        Level::Internal => marks.push(format!(
            "Internal: only for {}.",
            code_list(&st.internal_for)
        )),
    }
    if let Some(since) = &st.since {
        marks.push(format!("Since {since}."));
    }
    if let Some(d) = &st.deprecated {
        let instead = d
            .use_
            .as_ref()
            .map(|u| format!(": use `{u}` instead"))
            .unwrap_or_default();
        marks.push(format!(
            "Deprecated since {}{instead}. Removed in {}.",
            d.since, d.removal
        ));
    }
    if marks.is_empty() {
        return doc.to_string();
    }
    let doc = doc.trim();
    let marks = marks.join(" ");
    if doc.is_empty() {
        marks
    } else {
        format!("{doc}\n\n{marks}")
    }
}

/// Who may call, by isolation level: `any` for I4, else `up to I<n>`.
fn isolation(i: Isolation) -> String {
    if i == Isolation::I4 {
        "any".to_string()
    } else {
        format!("up to {i:?}")
    }
}

/// `a, b` in backticks, or `-` for none.
fn code_list(items: &[String]) -> String {
    if items.is_empty() {
        return "-".to_string();
    }
    items
        .iter()
        .map(|i| format!("`{i}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The Permissions section of a service page (contract spec 7.1): each
/// scope, what it allows and the calls it holds, then its params and the
/// legacy tools its calls need. Empty for a service with none of them.
fn scopes(ir: &Ir, s: &Service) -> String {
    let mut legacy: Vec<(String, Vec<String>)> = Vec::new();
    for tool in LEGACY_TOOLS {
        let calls: Vec<String> = s
            .calls
            .iter()
            .filter(|c| c.requires.tool == *tool)
            .map(|c| format!("{}.{}", s.key, c.name))
            .collect();
        if !calls.is_empty() {
            legacy.push(((*tool).to_string(), calls));
        }
    }
    if s.scopes.is_empty() && s.params.is_empty() && legacy.is_empty() {
        return String::new();
    }
    let mut o = String::from(if s.name == HOOKS {
        "## Permissions\n\nA plugin gets a point's scope by declaring the point under `[hooks]` in `plugin.toml` (`[hooks.tool_check]`). A scope's tool is `hooks:<scope>`.\n\n"
    } else {
        "## Permissions\n\nA plugin that declares this service gets its basic scopes, and any other it lists in `scopes = [...]`. A scope's tool is `<key>:<scope>`.\n\n"
    });
    if !s.scopes.is_empty() {
        o.push_str("| Scope | Allows | Granted | Consent | Includes | Calls |\n|---|---|---|---|---|---|\n");
        for sc in &s.scopes {
            let mut granted = if !sc.grantable {
                "never".to_string()
            } else if sc.basic {
                "basic".to_string()
            } else {
                "when listed".to_string()
            };
            if sc.grantable && !sc.tiers.is_empty() {
                let _ = write!(granted, " (tiers: {})", sc.tiers.join(", "));
            }
            if sc.eager {
                granted.push_str("; loads the plugin at start");
            }
            let mut consent = match sc.consent {
                Consent::None => "none",
                Consent::Install => "at install",
                Consent::FirstUse => "on first use",
            }
            .to_string();
            if sc.sensitive {
                consent.push_str("; asked again when an update adds calls");
            }
            let includes: Vec<String> = sc
                .implies
                .iter()
                .map(|i| format!("{}:{i}", s.key))
                .collect();
            let _ = writeln!(
                o,
                "| `{}:{}` | {} | {granted} | {consent} | {} | {} |",
                s.key,
                sc.name,
                cell(&sc.doc),
                code_list(&includes),
                code_list(&methods(ir, &s.key, &sc.name))
            );
        }
        o.push('\n');
    }
    if !s.params.is_empty() {
        o.push_str("| Parameter | Kind | Required | Values | Tokens only some tiers may use |\n|---|---|---|---|---|\n");
        for p in &s.params {
            let tokens = p
                .token_tiers
                .iter()
                .map(|(token, tiers)| format!("`{token}`: {}", tiers.join(", ")))
                .collect::<Vec<_>>();
            let tokens = if tokens.is_empty() {
                "-".to_string()
            } else {
                tokens.join("; ")
            };
            let _ = writeln!(
                o,
                "| `{}` | {} | {} | {} | {tokens} |",
                p.name,
                param_kind(p.kind),
                yes(p.required),
                code_list(&p.values)
            );
        }
        o.push('\n');
    }
    if !legacy.is_empty() {
        let tools = legacy
            .iter()
            .map(|(tool, calls)| format!("`{tool}` ({})", code_list(calls)))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            o,
            "Legacy tools, kept by name for paired clients and never granted to a plugin (contract spec 7.1): {tools}.\n"
        );
    }
    o
}

fn index(ir: &Ir) -> String {
    let mut o = head("Services");
    o.push_str("| Service | Version | What it does |\n|---|---|---|\n");
    for s in &ir.services {
        let _ = writeln!(
            o,
            "| [{}]({}.md) | {} | {} |",
            s.name,
            s.key,
            s.version,
            cell(first_line(&s.doc))
        );
    }
    o.push_str(
        "\nSee also the error codes page, `docs/errors.md` in the repo, and [permissions](permissions.md).\n",
    );
    o
}

fn service(ir: &Ir, s: &Service) -> String {
    let mut o = head(&format!("{} {}", s.name, s.version));
    let _ = writeln!(o, "{}\n", s.doc.trim());
    let luau = if s.name == HOOKS {
        format!("h7.{}", s.name)
    } else {
        format!("h7:GetService(\"{}\")", s.name)
    };
    let _ = writeln!(
        o,
        "Luau: `{luau}`. Protobuf package: `h7.svc.{}`. Schema file: `{}`.\n",
        s.key, s.file
    );
    o.push_str(&scopes(ir, s));
    if !s.calls.is_empty() {
        o.push_str(
            "## Calls\n\n| Call | Arguments | Returns | Needs | Errors |\n|---|---|---|---|---|\n",
        );
        for c in &s.calls {
            let (Some(req), Some(rep)) = (s.message(&c.request), s.message(&c.reply)) else {
                continue;
            };
            let name = match (c.stream, c.vault) {
                (true, true) => format!("`{}` (stream, vault)", c.name),
                (true, false) => format!("`{}` (stream)", c.name),
                (false, true) => format!("`{}` (vault)", c.name),
                (false, false) => format!("`{}`", c.name),
            };
            let errs = c
                .errors
                .iter()
                .map(|e| format!("`{e}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                o,
                "| {name} | {} | {} | {} | {errs} |",
                fields_text(s, req),
                fields_text(s, rep),
                needs(&c.requires)
            );
        }
        o.push('\n');
        for c in &s.calls {
            doc_section(&mut o, &c.name, &marked(&c.doc, &c.stability));
        }
    }
    if !s.events.is_empty() {
        o.push_str("## Events\n\n| Event | Fields | Visibility | Logged |\n|---|---|---|---|\n");
        for e in &s.events {
            let Some(m) = s.message(&e.message) else {
                continue;
            };
            let _ = writeln!(
                o,
                "| `{}` | {} | {} | {} |",
                e.name,
                fields_text(s, m),
                vis(e.visibility),
                yes(e.log)
            );
        }
        o.push('\n');
        for e in &s.events {
            doc_section(&mut o, &e.name, &marked(&e.doc, &e.stability));
        }
        let logged: Vec<_> = s.events.iter().filter(|e| e.log).collect();
        if !logged.is_empty() {
            o.push_str("## Log kinds\n\nEach logged event is a `LogEntry` of this kind. The summary is the one line a client shows for it; `{field}` stands for that field's value.\n\n| Kind | Summary |\n|---|---|\n");
            for e in logged {
                let _ = writeln!(o, "| `{}` | {} |", log_kind(s, e), cell(&summary(ir, s, e)));
            }
            o.push('\n');
        }
    }
    if !s.remotes.is_empty() {
        o.push_str("## Remotes\n\n| Remote | Kind | Direction | Arguments | Returns | Needs | Rate |\n|---|---|---|---|---|---|---|\n");
        for r in &s.remotes {
            let kind = match (r.kind, r.coalesce) {
                (RemoteKind::Event, _) => "RemoteEvent".to_string(),
                (RemoteKind::Function, _) => "RemoteFunction".to_string(),
                (RemoteKind::Unreliable, Some(Coalesce::Latest)) => {
                    "Unreliable (latest)".to_string()
                }
                (RemoteKind::Unreliable, Some(Coalesce::Drop)) => "Unreliable (drop)".to_string(),
                (RemoteKind::Unreliable, None) => "Unreliable".to_string(),
            };
            let direction = match r.direction {
                Direction::ClientToServer => "client to server",
                Direction::ServerToClient => "server to client",
                Direction::Both => "both",
            };
            let args = s
                .message(&r.args)
                .map(|m| fields_text(s, m))
                .unwrap_or_default();
            let returns = r
                .reply
                .as_ref()
                .and_then(|m| s.message(m))
                .map(|m| fields_text(s, m))
                .unwrap_or_else(|| "-".to_string());
            let _ = writeln!(
                o,
                "| `{}` | {kind} | {direction} | {args} | {returns} | {} | {} |",
                r.name,
                needs(&r.requires),
                r.rate
            );
        }
        o.push('\n');
        for r in &s.remotes {
            doc_section(&mut o, &r.name, &r.doc);
        }
    }
    o.push_str(&hooks_section(s));
    if !s.nodes.is_empty() {
        o.push_str("## State tree\n\n| Node | Path | Visibility | Properties | Children |\n|---|---|---|---|---|\n");
        for n in &s.nodes {
            let props = s
                .message(&n.message)
                .map(|m| {
                    m.fields
                        .iter()
                        .map(|f| {
                            let coalesced = if f.coalesce { ", coalesced" } else { "" };
                            format!(
                                "`{}: {}` ({}{coalesced})",
                                f.name,
                                f.ty.display_in(&s.key),
                                vis(f.visibility.unwrap_or(Visibility::ServerOnly))
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let children = n
                .children
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                o,
                "| `{}` | `{}` | {} | {props} | {children} |",
                n.name,
                n.path,
                vis(n.visibility)
            );
        }
        o.push('\n');
        for n in &s.nodes {
            doc_section(&mut o, &n.name, &n.doc);
        }
    }
    if !s.actions.is_empty() {
        o.push_str("## Actions\n\nClient actions that keys bind to. Each client keeps its own keys; the ids are shared.\n\n| Action | Label | What it does |\n|---|---|---|\n");
        for a in &s.actions {
            let _ = writeln!(o, "| `{}` | {} | {} |", a.id, cell(&a.label), cell(&a.doc));
        }
        o.push('\n');
    }
    if let Some(r) = &s.reserved {
        let keys = |list: &[String]| {
            list.iter()
                .map(|k| format!("`{k}`"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let _ = write!(
            o,
            "## Reserved keys\n\nKeys H7 keeps for itself. No action takes one, and a chord that starts with one never runs.\n\n- In every mode: {}.\n- Outside a plugin's own surface, also: {}, and every plain character.\n\n",
            keys(&r.core),
            keys(&r.input)
        );
    }
    if !s.client_commands.is_empty() {
        o.push_str("## Client commands\n\n`/` commands a window runs itself. Every other `/` line goes to the server.\n\n| Command | Label | Runs | What it does |\n|---|---|---|---|\n");
        for c in &s.client_commands {
            let _ = writeln!(
                o,
                "| `/{}` | {} | `{}` | {} |",
                c.name,
                cell(&c.label),
                c.action,
                cell(&c.doc)
            );
        }
        o.push('\n');
    }
    let types: Vec<&Message> = s
        .messages
        .iter()
        .filter(|m| m.origin == Origin::Type)
        .collect();
    if !types.is_empty() {
        o.push_str("## Types\n\n");
        for m in types {
            doc_section(&mut o, &m.name, &m.doc);
            o.push_str("| Field | # | Type | Notes |\n|---|---|---|---|\n");
            for f in &m.fields {
                let mut notes = cell(&f.doc);
                if f.secret {
                    notes.push_str(" secret");
                }
                let _ = writeln!(
                    o,
                    "| `{}` | {} | `{}` | {} |",
                    f.name,
                    f.n,
                    f.ty.display_in(&s.key),
                    notes.trim()
                );
            }
            o.push('\n');
        }
    }
    if !s.enums.is_empty() {
        o.push_str("## Enums\n\n");
        // Local services are not on the wire, so they have no TS.
        if !s.local {
            o.push_str("In TS, this service's `decode<Enum>(raw, warnings)` gives a value's name. A value the client does not know is `unknown` and raises a warning.\n\n");
        }
        for e in &s.enums {
            doc_section(&mut o, &e.name, &e.doc);
            o.push_str("| Value | # |\n|---|---|\n");
            for v in &e.values {
                let _ = writeln!(o, "| `{}` | {} |", v.name, v.n);
            }
            o.push('\n');
        }
    }
    o.push_str(&errors_section(ir, s));
    o
}

/// What a combine rule does, in one sentence.
fn combine_meaning(c: Combine) -> &'static str {
    match c {
        Combine::Strictest => {
            "deny wins over ask, and ask over pass; the chain stops at the first deny"
        }
        Combine::Sequence => "each hook sees the last one's output",
        Combine::First => "the first verdict other than pass wins",
    }
}

fn combine_word(c: Combine) -> &'static str {
    match c {
        Combine::Strictest => "strictest",
        Combine::Sequence => "sequence",
        Combine::First => "first",
    }
}

/// The Hook points section of a service page (plugin API v3 spec 8.1):
/// each point, its scope, input, verdicts, deadline and fault rule.
/// Empty for a service with none.
fn hooks_section(s: &Service) -> String {
    if s.hooks.is_empty() {
        return String::new();
    }
    let mut o = String::from(
        "## Hook points\n\nA plugin declares a point under `[hooks.<key>]` in `plugin.toml`, which grants its scope, and handles it with `Hooks:On(name, fn)`. A fault (an error, a timeout or a verdict the point does not allow) counts as the point's fault verdict, or the one the plugin picks.\n\n| Point | Key | Scope | Input | Verdicts | Chain | Deadline | On a fault |\n|---|---|---|---|---|---|---|---|\n",
    );
    for h in &s.hooks {
        let _ = writeln!(
            o,
            "| `{}` | `{}` | `{}` | `{}` | {} | {} | {} ms | `{}`; a plugin may pick {} |",
            h.name,
            h.key,
            h.scope,
            h.input,
            code_list(&h.verdicts),
            combine_word(h.combine),
            h.deadline_ms,
            h.fail,
            code_list(&h.fail_choices)
        );
    }
    o.push('\n');
    let mut combines: Vec<Combine> = Vec::new();
    for h in &s.hooks {
        if !combines.contains(&h.combine) {
            combines.push(h.combine);
        }
    }
    for c in combines {
        let _ = writeln!(o, "- **{}**: {}.", combine_word(c), combine_meaning(c));
    }
    o.push('\n');
    for h in &s.hooks {
        doc_section(&mut o, &h.name, &marked(&h.doc, &h.stability));
    }
    o
}

/// The Errors section of a service page: the codes its calls declare.
/// Empty for a service with none.
fn errors_section(ir: &Ir, s: &Service) -> String {
    let errs = s.errors(ir);
    if errs.is_empty() {
        return String::new();
    }
    let mut o = String::from(
        "## Errors\n\nBesides the built-in ones on the error codes page, `docs/errors.md` in the repo.\n\n| Code | Message | Cause | Next step | Details |\n|---|---|---|---|---|\n",
    );
    for e in errs {
        let details = e
            .details
            .as_ref()
            .zip(e.service.as_deref())
            .and_then(|(d, k)| {
                let owner = ir.service(k)?;
                Some(fields_text(owner, owner.message(d)?))
            })
            .unwrap_or_else(|| "-".to_string());
        let _ = writeln!(
            o,
            "| `{}` | {} | {} | {} | {details} |",
            e.code,
            cell(&e.message),
            cell(&e.doc),
            cell(&e.next)
        );
    }
    o.push('\n');
    o
}

/// Where the errors page is committed, from the repository root.
pub const ERRORS_PAGE: &str = "docs/errors.md";

/// A code's anchor on the errors page: `h7/backend_limited` is
/// `h7-backend_limited`.
pub fn anchor(code: &str) -> String {
    code.replace('/', "-")
}

/// What a class means and the exit status of a run that ends in it
/// (error codes spec 6.2 and 16).
fn class_row(c: Class) -> (&'static str, &'static str) {
    match c {
        Class::Input => (
            "The request is wrong: a bad argument, an unknown name, the wrong words for a command.",
            "2",
        ),
        Class::Grant => ("A grant, scope, consent, approval or pairing says no.", "4"),
        Class::Config => (
            "H7's own settings or files (`config.toml`, `backend.toml`, a setting value) are wrong.",
            "3",
        ),
        Class::Setup => (
            "The machine or the install lacks something: a program, a key file, a newer version, disk access.",
            "5",
        ),
        Class::Network => ("A link, TLS, a remote host or the network failed.", "6"),
        Class::Backend => (
            "An agent CLI or model API failed, refused, or sent something H7 cannot read.",
            "7",
        ),
        Class::Plugin => ("A plugin's code or manifest is wrong.", "8"),
        Class::State => (
            "The target is not in a state that allows this: missing, closed, taken, changed since read.",
            "9",
        ),
        Class::Limit => (
            "A cap was hit: a budget, quota, size, queue or plan limit.",
            "10",
        ),
        Class::Transient => ("Busy, a timeout, a restart in progress.", "11"),
        Class::H7 => (
            "A bug in H7: a state H7 should never reach, data H7 wrote that is damaged, a broken internal contract.",
            "1",
        ),
        Class::Info => (
            "Not a failure: H7 tells you something happened.",
            "0, or 130 for `h7/cancelled`",
        ),
    }
}

fn severity_meaning(s: Severity) -> &'static str {
    match s {
        Severity::Info => "A note, not a problem.",
        Severity::Warn => "Something is off, and H7 goes on.",
        Severity::Error => "What was asked failed.",
        Severity::Fatal => "The process or session cannot go on.",
    }
}

/// A fixer's badge and what it means.
fn fixer_badge(f: Fixer) -> (&'static str, &'static str) {
    match f {
        Fixer::Person => (
            "you",
            "You, the person using H7. The next step says what to do.",
        ),
        Fixer::Author => (
            "plugin author",
            "The author of the plugin that sent the request or raised the error. The fix line says what they change.",
        ),
        Fixer::H7 => ("H7", "H7's maintainers: it is a bug. `h7 bug` reports it."),
        Fixer::Nobody => ("nobody", "Nobody: it clears by itself."),
    }
}

/// A retry's badge and what it means.
fn retry_badge(r: Retry) -> (&'static str, &'static str) {
    match r {
        Retry::No => ("do not retry", "The same request fails again."),
        Retry::Yes => (
            "try again later",
            "The same request may work later, unchanged.",
        ),
        Retry::Auto => (
            "H7 retries",
            "H7 already retries it; do not add a retry of your own.",
        ),
    }
}

fn show_meaning(s: Show) -> &'static str {
    match s {
        Show::Message => "The filled message.",
        Show::Title => {
            "Only the title. The full text stays in server.log, the plugin log and `h7 debug`."
        }
        Show::Log => {
            "No notice. A call that fails with it answers with the title; the full text is kept in server.log only."
        }
    }
}

/// Text for a line of prose: on one line, with `<` escaped outside code
/// spans so `<name>` is not read as HTML.
fn prose(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_code = false;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for c in text.chars() {
        match c {
            '`' => {
                in_code = !in_code;
                out.push(c);
            }
            '<' if !in_code => out.push_str("&lt;"),
            c => out.push(c),
        }
    }
    out
}

/// A code span that holds `text` even when it has a backtick.
fn code_span(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.contains('`') {
        format!("`` {text} ``")
    } else {
        format!("`{text}`")
    }
}

/// A code as a link to its anchor when this page has it, else as code.
fn code_ref(ir: &Ir, code: &str) -> String {
    if ir.code(code).is_some() {
        format!("[`{code}`](#{})", anchor(code))
    } else {
        format!("`{code}`")
    }
}

/// The reference page of every core code (error codes spec 13): how to
/// read a code, one section per area (core first) with an anchor per code,
/// the renamed and retired names from `lock`, and where plugin codes are.
pub fn errors_page(ir: &Ir, lock: &ErrorsLock) -> String {
    let release = release();
    let mut o = head("Error codes");
    o.push_str("Every problem H7 reports has a code, such as `h7/backend_limited`. This page lists every code H7 itself declares. It is generated from `server/services/schema` and its `errors.lock`, so it always matches the build. `h7 explain <code>` prints the same facts in a terminal: `h7 explain h7/busy`, or a bare name such as `h7 explain busy`.\n\n");

    o.push_str("## How to read a code\n\n");
    o.push_str("A code is `<owner>/<name>`. The owner is `h7` for H7's own codes, or a plugin's name for that plugin's codes (`git/no_repo`, `git-sync/no_remote`). Every H7 code belongs to an area: the part of H7 that raises it. The area is not part of the code; each area is a section below.\n\n");
    o.push_str("Each code has a line of badges: its class, its severity, who can fix it and whether to try again. For example `limit · error · you · try again later`.\n\n");
    o.push_str("### Classes\n\nThe class says what kind of failure it is. It decides how a window shows it, and the exit status of a command that ends in it.\n\n| Class | Meaning | Exit status |\n|---|---|---|\n");
    for c in Class::all() {
        let (meaning, exit) = class_row(*c);
        let _ = writeln!(o, "| `{}` | {meaning} | {exit} |", c.word());
    }
    o.push_str("\nA run you stop with Ctrl+C exits 130.\n\n");
    o.push_str("### Severity\n\n| Severity | Meaning |\n|---|---|\n");
    for s in Severity::all() {
        let _ = writeln!(o, "| `{}` | {} |", s.word(), severity_meaning(*s));
    }
    o.push_str("\n### Who fixes it\n\n| Badge | Meaning |\n|---|---|\n");
    for f in Fixer::all() {
        let (badge, meaning) = fixer_badge(*f);
        let _ = writeln!(o, "| {badge} | {meaning} |");
    }
    o.push_str("\nA code marked \"caller's fault\" says the request itself was wrong, so whoever sent it fixes it: a plugin's author, H7 for its own windows, or you for a command you typed.\n");
    o.push_str("\n### Retry\n\n| Badge | Meaning |\n|---|---|\n");
    for r in Retry::all() {
        let (badge, meaning) = retry_badge(*r);
        let _ = writeln!(o, "| {badge} | {meaning} |");
    }
    o.push_str("\n### What a window shows\n\nMost codes show their filled message. Some show less, because their text may hold words H7 cannot vet:\n\n| Show | A window shows |\n|---|---|\n");
    for s in Show::all() {
        let _ = writeln!(o, "| `{}` | {} |", s.word(), show_meaning(*s));
    }
    o.push('\n');

    // Core first, then the other areas by name, then any code without one.
    let mut areas: Vec<&Area> = ir
        .areas
        .iter()
        .filter(|a| {
            ir.codes()
                .any(|e| e.area.as_deref() == Some(a.name.as_str()))
        })
        .collect();
    areas.sort_by_key(|a| (a.name != CORE_AREA, a.name.clone()));
    let shared: Vec<&ErrorInfo> = sorted(ir.codes().filter(|e| e.area.is_none()));

    o.push_str("## Areas\n\n");
    for a in &areas {
        let _ = writeln!(o, "- [{}](#{})", a.name, a.name);
    }
    if !shared.is_empty() {
        o.push_str("- [Shared](#shared)\n");
    }
    o.push_str("- [Renamed and retired codes](#renamed-and-retired-codes)\n- [Plugin codes](#plugin-codes)\n\n");

    for a in &areas {
        let _ = writeln!(o, "## {}\n", a.name);
        let doc = if a.service {
            first_line(&a.doc)
        } else {
            a.doc.as_str()
        };
        let doc = prose(doc);
        if !doc.is_empty() {
            let _ = writeln!(o, "{doc}\n");
        }
        let prefix = if a.prefix.is_empty() {
            "none, a closed list".to_string()
        } else {
            format!("`{}`", a.prefix)
        };
        let _ = writeln!(o, "Prefix: {prefix}. Owner: `{}`.\n", a.owner.trim());
        let codes = sorted(
            ir.codes()
                .filter(|e| e.area.as_deref() == Some(a.name.as_str())),
        );
        for e in codes {
            code_entry(&mut o, e, lock, &release);
        }
    }
    if !shared.is_empty() {
        o.push_str("## Shared\n\nCodes any service's call may name.\n\n");
        for e in shared {
            code_entry(&mut o, e, lock, &release);
        }
    }

    o.push_str("## Renamed and retired codes\n\nA name in these tables is never used for another code.\n\n");
    let renamed: Vec<_> = lock
        .iter()
        .filter_map(|(old, x)| Some((old, x.renamed.as_deref()?, x.alias_until.as_deref())))
        .collect();
    if !renamed.is_empty() {
        o.push_str("### Renamed\n\nThe old name still works until the release named.\n\n| Old name | Now | Old name works until |\n|---|---|---|\n");
        for (old, new, until) in renamed {
            let _ = writeln!(
                o,
                "| `{old}` | {} | {} |",
                code_ref(ir, new),
                until.unwrap_or("-")
            );
        }
        o.push('\n');
    }
    let retired: Vec<_> = lock
        .iter()
        .filter_map(|(code, x)| Some((code, x.retired.as_deref()?, x)))
        .collect();
    if !retired.is_empty() {
        o.push_str(
            "### Retired\n\n| Code | Retired in | Replaced by | What it was |\n|---|---|---|---|\n",
        );
        for (code, when, x) in retired {
            let by = x
                .replaced_by
                .as_deref()
                .map_or_else(|| "-".to_string(), |c| code_ref(ir, c));
            let _ = writeln!(
                o,
                "| `{code}` | {when} | {by} | {} |",
                cell(&prose(x.doc.as_deref().unwrap_or("")))
            );
        }
        o.push('\n');
    }

    o.push_str("## Plugin codes\n\nPlugin codes are not on this page. A plugin declares its own under `[errors]` in its `plugin.toml`, and its page in the [plugin library](https://h7.adam.lol/plugins) will list them. `h7 explain <code>` reads them from an installed plugin.\n");
    o
}

/// Codes sorted by code.
fn sorted<'a>(codes: impl Iterator<Item = &'a ErrorInfo>) -> Vec<&'a ErrorInfo> {
    let mut v: Vec<&ErrorInfo> = codes.collect();
    v.sort_by(|a, b| a.code.cmp(&b.code));
    v
}

/// One code: its anchor and heading, its badges, title and doc, then its
/// texts and history.
fn code_entry(o: &mut String, e: &ErrorInfo, lock: &ErrorsLock, release: &str) {
    let _ = writeln!(o, "<a id=\"{}\"></a>\n", anchor(&e.code));
    let _ = writeln!(o, "### `{}`\n", e.code);
    if let Some(c) = e.class {
        let _ = writeln!(
            o,
            "{} · {} · {} · {}\n",
            c.class.word(),
            c.severity.word(),
            fixer_badge(c.fixer).0,
            retry_badge(c.retry).0
        );
    }
    let title = prose(&e.title);
    if !title.is_empty() {
        let _ = writeln!(o, "**{title}**\n");
    }
    let doc = prose(&e.doc);
    if !doc.is_empty() {
        let _ = writeln!(o, "{doc}\n");
    }
    let mut lines = Vec::new();
    if !e.message.trim().is_empty() {
        lines.push(format!("Message: {}", code_span(&e.message)));
    }
    if !e.next.trim().is_empty() {
        lines.push(format!("Next: {}", prose(&e.next)));
    }
    if !e.fix.trim().is_empty() {
        lines.push(format!("Fix: {}", prose(&e.fix)));
    }
    if e.show != Show::Message {
        lines.push(format!("Shows: {}", show_meaning(e.show)));
    }
    if e.caller_fault {
        lines.push("Caller's fault: whoever sent the request fixes it.".to_string());
    }
    // As h7-errors' BUILTIN has it: the release the lock first saw the code
    // in, then the schema's own `since`, then this release.
    let since = lock
        .get(&e.code)
        .map(|x| x.since.as_str())
        .or(e.since.as_deref())
        .unwrap_or(release);
    lines.push(format!("Since: {since}"));
    if let Some(d) = &e.deprecated {
        lines.push(format!("Deprecated: it goes in {d}"));
    }
    if !e.replaces.is_empty() {
        let old: Vec<String> = e.replaces.iter().map(|r| format!("`{r}`")).collect();
        lines.push(format!("Renamed from: {}", old.join(", ")));
    }
    for l in lines {
        let _ = writeln!(o, "- {l}");
    }
    o.push('\n');
}

fn permissions(ir: &Ir) -> String {
    let mut o = head("Permissions");
    o.push_str("What each call and remote needs from the caller's grant (spec 8). The Warden checks the same table, `registry::METHODS` and `registry::REMOTES`, generated from the same schema.\n\n| Tool | Used by | Workspace | Tokens | Wall clock | Spawns | Isolation |\n|---|---|---|---|---|---|---|\n");
    let mut by_tool: BTreeMap<&str, Vec<(String, &Requires)>> = BTreeMap::new();
    for s in &ir.services {
        for c in &s.calls {
            by_tool
                .entry(c.requires.tool.as_str())
                .or_default()
                .push((format!("`{}.{}`", s.key, c.name), &c.requires));
        }
        for r in &s.remotes {
            by_tool
                .entry(r.requires.tool.as_str())
                .or_default()
                .push((format!("remote `{}.{}`", s.key, r.name), &r.requires));
        }
    }
    for (tool, users) in by_tool {
        for (user, r) in users {
            let _ = writeln!(
                o,
                "| `{tool}` | {user} | {} | {} | {} | {} | {} |",
                workspace(r.workspace),
                yes(r.tokens),
                yes(r.wall_clock),
                yes(r.spawns),
                isolation(r.isolation)
            );
        }
    }
    o
}

/// Where the plugin author reference is committed, from the repository
/// root. The folder also holds hand-written pages (`testing.md`).
pub const REFERENCE_DIR: &str = "docs/plugins/api";

/// How every reference page starts, so the freshness check can tell the
/// generator's pages in [`REFERENCE_DIR`] from the hand-written ones.
pub const REFERENCE_MARK: &str = "<!-- @generated by h7-services-gen";

/// The service H7 calls a plugin through. `h7:GetService` never hands it
/// out: its calls are the host's, made to the plugin.
const HOST_ONLY: &str = "Plugin";

/// Services `h7:GetService` hands out at one actor's address, by name: the
/// plugin runtime's `bridge::ADDRESSED`. Its tests check the two match.
pub const ADDRESSED: &[&str] = &["Thread"];

/// The service a plugin never lists under `[services]` (plugin API v3
/// 8.4): it declares each point as `[hooks.<key>]`, which grants the
/// point's scope, and reaches the service as `h7.Hooks`.
const HOOKS: &str = "Hooks";

/// The service a plugin never lists under `[services]` either (plugin API
/// v3 23.5): it declares each job as `[schedule.<name>]`, which grants
/// `schedule:jobs` and the service.
const SCHEDULE: &str = "Schedule";

/// The reference page of the thread events a plugin reads (plugin API v3
/// 16.4), without `.md`. No service has this key.
pub const EVENTS_PAGE: &str = "events";

/// The reference page of the error classes, without `.md`. No service has
/// this key.
pub const CLASSES_PAGE: &str = "error-classes";

/// Services whose plugin table the plugin runtime writes, by name, with
/// the file under `server/plugins/runtime/types` that types it. The plugin
/// runtime's tests check each file declares the service.
pub const RUNTIME_TYPES: &[(&str, &str)] = &[
    ("Input", "UI"),
    ("Net", "Net"),
    ("Secrets", "Secrets"),
    ("Settings", "Settings"),
    ("Tasks", "Tasks"),
    ("UI", "UI"),
];

/// Whether a plugin can use the service: a runtime-local one, or one
/// `h7:GetService` hands out (the rule of its generated overloads) with a
/// scope a plugin may hold or a signal it can connect to.
fn for_plugins(ir: &Ir, s: &Service) -> bool {
    if s.local {
        return true;
    }
    if s.name == HOST_ONLY {
        return false;
    }
    let events = !dluau::plugin_events(ir, s).is_empty();
    let handed_out = !s.calls.is_empty() || events;
    handed_out && (events || s.scopes.iter().any(|sc| sc.grantable))
}

/// The plugin author reference: an index, and a page per service a plugin
/// can use with its scopes, consent, calls, parked calls, signals and
/// errors. Committed under [`REFERENCE_DIR`], each path from the
/// repository root.
pub fn reference(ir: &Ir) -> Vec<OutFile> {
    let mut services: Vec<&Service> = ir.services.iter().filter(|s| for_plugins(ir, s)).collect();
    services.sort_by(|a, b| a.key.cmp(&b.key));
    let mut out = vec![OutFile {
        path: format!("{REFERENCE_DIR}/index.md"),
        contents: reference_index(ir, &services),
    }];
    for s in services {
        out.push(OutFile {
            path: format!("{REFERENCE_DIR}/{}.md", s.key),
            contents: reference_page(ir, s),
        });
    }
    if let Some(page) = events_page(ir) {
        out.push(OutFile {
            path: format!("{REFERENCE_DIR}/{EVENTS_PAGE}.md"),
            contents: page,
        });
    }
    out.push(OutFile {
        path: format!("{REFERENCE_DIR}/{CLASSES_PAGE}.md"),
        contents: classes_page(),
    });
    out
}

fn reference_head(from: &str, title: &str) -> String {
    format!("{REFERENCE_MARK} from {from}. Do not edit. -->\n\n# {title}\n\n")
}

fn reference_index(ir: &Ir, services: &[&Service]) -> String {
    let mut o = reference_head("server/services/schema", "Plugin API reference");
    o.push_str("Every service a plugin can use. Declare it under `[services]` in `plugin.toml`, then get it with `h7:GetService(name)`. Each page says what the service does, the scopes a plugin can hold for it and what they ask the person, its calls and its errors.\n\n");
    if services.iter().any(|s| s.name == HOOKS) {
        o.push_str("Hooks is the one exception: never list it under `[services]`. Declare each point you use as `[hooks.<key>]`, then use `h7.Hooks`.\n\n");
    }
    if services.iter().any(|s| s.name == SCHEDULE) {
        o.push_str("Schedule is not listed under `[services]` either. Declare each job you set as `[schedule.<name>]`, then get it with `h7:GetService(\"Schedule\")`.\n\n");
    }
    for local in [true, false] {
        let rows: Vec<&&Service> = services.iter().filter(|s| s.local == local).collect();
        if rows.is_empty() {
            continue;
        }
        if local {
            o.push_str("## Runtime services\n\nThey run inside the plugin runtime.\n\n");
        } else {
            o.push_str("## H7 services\n\nTheir calls go to H7, and each needs a scope, listed under Permissions on its page.\n\n");
        }
        o.push_str("| Service | Version | What it does |\n|---|---|---|\n");
        for s in rows {
            let _ = writeln!(
                o,
                "| [{}]({}.md) | {} | {} |",
                s.name,
                s.key,
                s.version,
                cell(first_line(&s.doc))
            );
        }
        o.push('\n');
    }
    if services.iter().any(|s| s.name == HOOKS) {
        o.push_str(
            "[Hooks](hooks.md#points) lists every hook point with its input and its verdicts. ",
        );
    }
    if ir.message(THREAD_EVENTS.0, THREAD_EVENTS.1).is_some() {
        let _ = write!(
            o,
            "[Thread events]({EVENTS_PAGE}.md) lists every log kind `Threads.Events` hands a plugin. "
        );
    }
    let _ = writeln!(
        o,
        "[Error classes]({CLASSES_PAGE}.md) says what each class of error means.\n"
    );
    o.push_str("[The test harness](testing.md) runs a plugin's specs. The pages of H7 0.5's plugin API are in `docs/archive/plugins-0.5` in the repo.\n");
    o
}

/// The range a plugin declares for the service as it is now: `^<major>.<minor>`.
fn range(s: &Service) -> String {
    semver::Version::parse(&s.version).map_or_else(
        |_| s.version.clone(),
        |v| format!("^{}.{}", v.major, v.minor),
    )
}

fn reference_page(ir: &Ir, s: &Service) -> String {
    let mut o = reference_head(&format!("server/services/schema/{}", s.file), &s.name);
    let _ = writeln!(o, "{}\n", s.doc.trim());
    let get = if ADDRESSED.contains(&s.name.as_str()) {
        format!(
            "get one {key} with `local {name} = h7:GetService(\"{name}\"):At({key})`, where `{key}` is its address. The calls below are on that table",
            name = s.name,
            key = s.key
        )
    } else {
        format!(
            "get it with `local {name} = h7:GetService(\"{name}\")`",
            name = s.name
        )
    };
    if s.name == HOOKS {
        let _ = writeln!(
            o,
            "Version {}. Do not list it under `[services]` in `plugin.toml`: that is refused. Declare each point you use as `[hooks.<key>]` instead, which grants the point's scope, then use `local {name} = h7.{name}`.\n",
            s.version,
            name = s.name
        );
    } else if s.name == SCHEDULE {
        let _ = writeln!(
            o,
            "Version {}. Do not list it under `[services]` in `plugin.toml`: that is refused. Declare each job you set as `[schedule.<name>]` with a `why` instead, which grants `schedule:jobs` and the service, then {get}.\n",
            s.version
        );
    } else {
        let _ = writeln!(
            o,
            "Version {}. Declare it under `[services]` in `plugin.toml` as `{} = \"{}\"`, then {get}.\n",
            s.version,
            s.key,
            range(s)
        );
    }
    let runtime = RUNTIME_TYPES
        .iter()
        .find(|(name, _)| *name == s.name)
        .map(|(_, file)| *file);
    if s.local {
        o.push_str("It runs inside the plugin runtime.");
        if let Some(file) = runtime {
            let _ = write!(
                o,
                " Its functions and types are in `server/plugins/runtime/types/{file}.d.luau` in the repo."
            );
        }
        o.push_str("\n\n");
    } else if let Some(file) = runtime {
        let _ = writeln!(
            o,
            "The plugin runtime writes its table, so its types are in `server/plugins/runtime/types/{file}.d.luau` in the repo and can differ from the calls below.\n"
        );
    } else {
        let _ = writeln!(
            o,
            "Its types are in `devtools/docs/types/services/{}.d.luau` in the repo.\n",
            s.name
        );
    }
    o.push_str(&scopes(ir, s));
    o.push_str(&reference_calls(ir, s));
    o.push_str(&reference_signals(ir, s));
    o.push_str(&hooks_section(s));
    if s.name == HOOKS {
        o.push_str(&points_section(ir));
    }
    o.push_str(&errors_section(ir, s));
    o
}

/// The Calls section of a reference page, as Luau sees them. Empty for a
/// service with none.
fn reference_calls(ir: &Ir, s: &Service) -> String {
    if s.calls.is_empty() {
        return String::new();
    }
    let mut o = String::from(
        "## Calls\n\nEach returns a `Future` (a `Stream` for a stream call): `:Await()` (a Stream: `:Next()`) gives the value and an error.\n\n| Call | Returns | Needs | Errors |\n|---|---|---|---|\n",
    );
    let mut parked = false;
    for c in &s.calls {
        let (Some(req), Some(rep)) = (s.message(&c.request), s.message(&c.reply)) else {
            continue;
        };
        let args = req
            .fields
            .iter()
            .map(|f| format!("{}: {}", dluau::param(&f.name), dluau::luau_type(ir, &f.ty)))
            .collect::<Vec<_>>()
            .join(", ");
        let wrap = if c.stream { "Stream" } else { "Future" };
        let mark = if c.status == CallStatus::Parked {
            parked = true;
            " (parked)"
        } else {
            ""
        };
        let _ = writeln!(
            o,
            "| {}{mark} | {} | {} | {} |",
            cell(&format!("`{}({args})`", c.name.to_upper_camel_case())),
            cell(&format!("`{wrap}<{}>`", dluau::reply_type(ir, s, rep))),
            needs(&c.requires),
            code_list(&c.errors)
        );
    }
    o.push('\n');
    if parked {
        o.push_str("A parked call is in the types but does nothing yet in this H7. `plugin check` warns about a call to it (`h7/check_parked`).\n\n");
    }
    for c in &s.calls {
        let doc = if c.status == CallStatus::Parked {
            format!("Parked. {}", c.doc.trim())
        } else {
            c.doc.clone()
        };
        doc_section(
            &mut o,
            &c.name.to_upper_camel_case(),
            &marked(&doc, &c.stability),
        );
    }
    o
}

/// The Signals section of a reference page: the events a plugin can
/// connect to. Empty for a service with none.
fn reference_signals(ir: &Ir, s: &Service) -> String {
    let events = dluau::plugin_events(ir, s);
    if events.is_empty() {
        return String::new();
    }
    let mut o = String::from("## Signals\n\n| Signal | Carries |\n|---|---|\n");
    for e in &events {
        let Some(m) = s.message(&e.message) else {
            continue;
        };
        let carries = if m.fields.is_empty() {
            "-".to_string()
        } else {
            m.fields
                .iter()
                .map(|f| format!("`{}: {}`", f.name, dluau::luau_type(ir, &f.ty)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let _ = writeln!(o, "| `{}` | {carries} |", e.name.to_upper_camel_case());
    }
    o.push('\n');
    for e in &events {
        doc_section(
            &mut o,
            &e.name.to_upper_camel_case(),
            &marked(&e.doc, &e.stability),
        );
    }
    o
}

/// The Points section of the Hooks page (plugin API v3 8.1 and 16.4): per
/// point its rules, the input its handler gets, the verdicts it may answer,
/// its manifest entry and a handler. Empty when no service has a point.
fn points_section(ir: &Ir) -> String {
    let points = ir.hooks();
    if points.is_empty() {
        return String::new();
    }
    let mut o = String::from(
        "## Points\n\nEach point is declared in the schema file of the thing it guards. `plugin.toml` names a point by its key, Luau by its dotted name.\n\n",
    );
    for (s, h) in points {
        let _ = writeln!(o, "### {}\n", h.name);
        let doc = marked(&h.doc, &h.stability);
        let doc = doc.trim();
        if !doc.is_empty() {
            let _ = writeln!(o, "{doc}\n");
        }
        o.push_str("| Key | Scope | Chain | Deadline | On a fault |\n|---|---|---|---|---|\n");
        let _ = writeln!(
            o,
            "| `{}` | `{}` | {}: {} | {} ms | `{}`; a plugin may pick {} |\n",
            h.key,
            h.scope,
            combine_word(h.combine),
            combine_meaning(h.combine),
            h.deadline_ms,
            h.fail,
            code_list(&h.fail_choices)
        );
        let input = format!("{}{}", s.name, h.input);
        let _ = writeln!(
            o,
            "Declared in `server/services/schema/{}`. The handler gets a `{input}`.\n",
            s.file
        );
        if let Some(m) = s.message(&h.input) {
            if !m.doc.trim().is_empty() {
                let _ = writeln!(o, "{}\n", m.doc.trim());
            }
            o.push_str(&luau_fields(ir, m));
        }
        let _ = writeln!(
            o,
            "It answers a `{}{}`: {}.\n",
            s.name,
            h.verdict_type(),
            code_span(&dluau::verdict_union(s, h))
        );
        let _ = writeln!(
            o,
            "```toml\n[hooks.{}]\nwhy = \"What your plugin does with it. H7 shows this at install.\"\nfail = \"{}\"\n```\n",
            h.key, h.fail
        );
        let _ = writeln!(
            o,
            "```luau-fragment\nHooks:On(\"{}\", function(req: {input}): {}{}\n\treturn \"pass\"\nend)\n```\n",
            h.name,
            s.name,
            h.verdict_type()
        );
    }
    o
}

/// A message's fields as Luau sees them: a table of name, type and doc.
fn luau_fields(ir: &Ir, m: &Message) -> String {
    if m.fields.is_empty() {
        return "It has no fields.\n\n".to_string();
    }
    let mut o = String::from("| Field | Type | What it is |\n|---|---|---|\n");
    for f in &m.fields {
        let doc = if f.doc.trim().is_empty() {
            "-".to_string()
        } else {
            cell(&f.doc)
        };
        let _ = writeln!(
            o,
            "| `{}` | {} | {doc} |",
            f.name.to_upper_camel_case(),
            cell(&format!("`{}`", dluau::luau_type(ir, &f.ty)))
        );
    }
    o.push('\n');
    o
}

/// The Thread events page (plugin API v3 8.5 and 16.4): the envelope
/// `Threads.Events` hands a plugin, its filter, and every log kind with its
/// body. None without the envelope type in the schema.
fn events_page(ir: &Ir) -> Option<String> {
    let (key, name) = THREAD_EVENTS;
    let s = ir.service(key)?;
    let m = s.message(name)?;
    let mut o = reference_head(
        &format!("server/services/schema/{}", s.file),
        "Thread events",
    );
    let _ = writeln!(o, "{}\n", m.doc.trim());
    let _ = writeln!(
        o,
        "`{n}.Events:Connect(filter, fn, onError)` calls `fn` with each event that matches `filter`, until you disconnect it. It needs `{key}:read`, as `Transcript` does. A connection that falls 1,000 events behind is closed with `h7/svc_busy`: `onError` gets the code and the last seq `fn` was given, and the plugin may connect again and read what it missed with `Transcript`. Its types are in `devtools/docs/types/services/{n}.d.luau` in the repo.\n",
        n = s.name
    );
    o.push_str("```luau\n--!strict\n");
    let _ = writeln!(o, "local {n} = h7:GetService(\"{n}\")\n", n = s.name);
    let _ = writeln!(
        o,
        "{n}.Events:Connect({{ Kinds = {{ \"turn_ended\" }} }}, function(ev: {n}Event)\n\tprint(ev.Kind, ev.Seq, ev.Turn)\nend)\n```\n",
        n = s.name
    );
    o.push_str("## The envelope\n\n| Field | Type | What it is |\n|---|---|---|\n");
    for f in &m.fields {
        let field = f.name.to_upper_camel_case();
        let (ty, doc) = match f.name.as_str() {
            "body" => (
                "table".to_string(),
                "The entry's own fields, by its kind: see below.".to_string(),
            ),
            "kind" => (
                "string".to_string(),
                "The log kind: `thread.tool_result`.".to_string(),
            ),
            _ => (
                dluau::luau_type(ir, &f.ty),
                if f.doc.trim().is_empty() {
                    "-".to_string()
                } else {
                    cell(&f.doc)
                },
            ),
        };
        let _ = writeln!(o, "| `{field}` | `{ty}` | {doc} |");
    }
    o.push('\n');
    o.push_str("## The filter\n\n| Field | Type | What it is |\n|---|---|---|\n| `Kinds` | `{ string }?` | Log kinds. A name without a dot means `thread.<name>`. Unset means every kind. |\n| `Thread` | `string?` | One thread's address. Unset means every thread. |\n\n");
    o.push_str("## Kinds\n\nEach kind's `Body`, as Luau sees it.\n\n| Kind | Body | What it is |\n|---|---|---|\n");
    let wire = ir.wire();
    let mut rows: Vec<(String, String, String)> = Vec::new();
    for svc in &wire.services {
        for e in dluau::plugin_events(ir, svc).into_iter().filter(|e| e.log) {
            let Some(body) = svc.message(&e.message) else {
                continue;
            };
            let fields = if body.fields.is_empty() {
                "-".to_string()
            } else {
                body.fields
                    .iter()
                    .map(|f| {
                        format!(
                            "`{}: {}`",
                            f.name.to_upper_camel_case(),
                            dluau::luau_type(ir, &f.ty)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            rows.push((log_kind(svc, e), fields, cell(&first_sentence(&e.doc))));
        }
    }
    rows.sort();
    for (kind, fields, doc) in rows {
        let _ = writeln!(o, "| `{kind}` | {} | {doc} |", cell(&fields));
    }
    o.push('\n');
    Some(o)
}

/// A doc's first sentence, on one line.
fn first_sentence(doc: &str) -> String {
    let words = doc.split_whitespace().collect::<Vec<_>>().join(" ");
    match words.find(". ") {
        Some(i) => words[..=i].to_string(),
        None => words,
    }
}

/// The Error classes page (plugin API v3 16.4): what an error's class,
/// retry and fixer say, from the same words as `docs/errors.md`.
fn classes_page() -> String {
    let mut o = reference_head("server/errors/model", "Error classes");
    o.push_str("Every error a plugin gets is an `H7Error` table (`server/plugins/runtime/types/Core.d.luau` in the repo). Its `code` says what happened. Its `class` says what kind of failure it is, so act on the class, never on the text of a code or a message. `retry` says whether the same call may work later, and `fixer` who can fix it. Every code H7 declares, with its class, is in `docs/errors.md` in the repo, and `h7 explain <code>` prints one.\n\n");
    o.push_str(
        "A plugin's own codes, under `[errors]` in `plugin.toml`, take the same classes, all but `h7`, which is for bugs in H7.\n\n",
    );
    o.push_str("## Classes\n\n| Class | Meaning |\n|---|---|\n");
    for c in Class::all() {
        let _ = writeln!(o, "| `{}` | {} |", c.word(), class_row(*c).0);
    }
    o.push_str("\n## Retry\n\n| Retry | Meaning |\n|---|---|\n");
    for r in Retry::all() {
        let _ = writeln!(o, "| `{}` | {} |", r.word(), retry_badge(*r).1);
    }
    o.push_str("\n## Who fixes it\n\n| Fixer | Meaning |\n|---|---|\n");
    for f in Fixer::all() {
        let _ = writeln!(o, "| `{}` | {} |", f.word(), fixer_badge(*f).1);
    }
    o.push('\n');
    o
}
