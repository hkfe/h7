//! Markdown docs: an index, one page per service, every error and every
//! permission. Generated from the same IR as the code, so they cannot drift.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::emit::{HEADER_LINE, OutFile, first_line};
use crate::ir::{BUILTIN_ERRORS, Ir, Message, Origin, Requires, Service};
use crate::model::{Coalesce, Direction, Isolation, RemoteKind, Visibility, WorkspaceAccess};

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
        path: "docs/errors.md".to_string(),
        contents: errors(ir),
    });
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

/// Who may call, by isolation level: `any` for I4, else `up to I<n>`.
fn isolation(i: Isolation) -> String {
    if i == Isolation::I4 {
        "any".to_string()
    } else {
        format!("up to {i:?}")
    }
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
    o.push_str("\nSee also [errors](errors.md) and [permissions](permissions.md).\n");
    o
}

fn service(ir: &Ir, s: &Service) -> String {
    let mut o = head(&format!("{} {}", s.name, s.version));
    let _ = writeln!(o, "{}\n", s.doc.trim());
    let _ = writeln!(
        o,
        "Luau: `h7:GetService(\"{}\")`. Protobuf package: `h7.svc.{}`. Schema file: `{}`.\n",
        s.name, s.key, s.file
    );
    if !s.calls.is_empty() {
        o.push_str(
            "## Calls\n\n| Call | Arguments | Returns | Needs | Errors |\n|---|---|---|---|---|\n",
        );
        for c in &s.calls {
            let (Some(req), Some(rep)) = (s.message(&c.request), s.message(&c.reply)) else {
                continue;
            };
            let name = match (c.stream, c.vault) {
                (true, _) => format!("`{}` (stream)", c.name),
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
            let _ = writeln!(o, "### {}\n\n{}\n", c.name, c.doc.trim());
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
    }
    if !s.nodes.is_empty() {
        o.push_str("## State tree\n\n| Node | Path | Visibility | Properties | Children |\n|---|---|---|---|---|\n");
        for n in &s.nodes {
            let props = s
                .message(&n.message)
                .map(|m| {
                    m.fields
                        .iter()
                        .map(|f| {
                            format!(
                                "`{}: {}` ({})",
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
    }
    let types: Vec<&Message> = s
        .messages
        .iter()
        .filter(|m| m.origin == Origin::Type)
        .collect();
    if !types.is_empty() {
        o.push_str("## Types\n\n");
        for m in types {
            let _ = writeln!(
                o,
                "### {}\n\n{}\n\n| Field | # | Type | Notes |\n|---|---|---|---|",
                m.name,
                m.doc.trim()
            );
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
        for e in &s.enums {
            let _ = writeln!(
                o,
                "### {}\n\n{}\n\n| Value | # |\n|---|---|",
                e.name,
                e.doc.trim()
            );
            for v in &e.values {
                let _ = writeln!(o, "| `{}` | {} |", v.name, v.n);
            }
            o.push('\n');
        }
    }
    let errs = s.errors(ir);
    if !errs.is_empty() {
        o.push_str("## Errors\n\nBesides the built-in ones in [errors](errors.md).\n\n| Code | Message | Next step |\n|---|---|---|\n");
        for e in errs {
            let _ = writeln!(
                o,
                "| `{}` | {} | {} |",
                e.code,
                cell(&e.message),
                cell(&e.next)
            );
        }
        o.push('\n');
    }
    o
}

fn errors(ir: &Ir) -> String {
    let mut o = head("Errors");
    o.push_str("Every error has a code, a message, a cause and a next step (spec 10.2).\n\n| Code | Message | Next step | Declared in |\n|---|---|---|---|\n");
    let mut rows: Vec<(String, String, String, String)> = BUILTIN_ERRORS
        .iter()
        .map(|(c, m, n)| {
            (
                c.to_string(),
                m.to_string(),
                n.to_string(),
                "built in".to_string(),
            )
        })
        .collect();
    for e in &ir.errors {
        let at = match &e.service {
            Some(k) => k.clone(),
            None => format!("shared ({})", e.file),
        };
        rows.push((e.code.clone(), e.message.clone(), e.next.clone(), at));
    }
    rows.sort();
    for (code, message, next, at) in rows {
        let _ = writeln!(
            o,
            "| `{code}` | {} | {} | {at} |",
            cell(&message),
            cell(&next)
        );
    }
    o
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
