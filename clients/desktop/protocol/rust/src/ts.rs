//! Generates `clients/desktop/src/protocol.ts` from the types here. (The
//! TUI's copy is now its own model, `clients/tui/src/model.ts`: it is on
//! H7 0.6 and speaks no 0.5 protocol.)
//!
//! The test fails when the checked-in file is stale. To write it:
//! `H7_WRITE_PROTOCOL_TS=1 cargo test -p h7-protocol protocol_ts`.

use std::fs;
use std::path::Path;

use ts_rs::{Config, TS};

use crate::*;

/// The files written, from the repo root.
const OUTPUTS: [&str; 1] = ["clients/desktop/src/protocol.ts"];

const HEADER: &str = "\
// The H7 protocol: the messages between the TUI and h7-server.
//
// Generated from the h7-protocol crate; do not edit. To regenerate:
// H7_WRITE_PROTOCOL_TS=1 cargo test -p h7-protocol protocol_ts
";

fn generate() -> String {
    // JSON numbers are JS numbers.
    let cfg = Config::new().with_large_int("number");
    let decls = [
        ClientMessage::decl(&cfg),
        ServerMessage::decl(&cfg),
        Event::decl(&cfg),
        UiPiece::decl(&cfg),
        BackendTag::decl(&cfg),
        Chat::decl(&cfg),
        SessionInfo::decl(&cfg),
        Background::decl(&cfg),
        Queued::decl(&cfg),
        Command::decl(&cfg),
        Source::decl(&cfg),
        Agent::decl(&cfg),
        AgentState::decl(&cfg),
        Todo::decl(&cfg),
        Question::decl(&cfg),
        QuestionOption::decl(&cfg),
        Level::decl(&cfg),
        GoalState::decl(&cfg),
        ToolView::decl(&cfg),
        ToolKind::decl(&cfg),
        PickOption::decl(&cfg),
        Span::decl(&cfg),
        Style::decl(&cfg),
        KeyBinding::decl(&cfg),
        ScreenView::decl(&cfg),
        Slot::decl(&cfg),
        Anim::decl(&cfg),
        AnimKind::decl(&cfg),
        Transition::decl(&cfg),
        TransitionKind::decl(&cfg),
        Action::decl(&cfg),
        Placement::decl(&cfg),
        Column::decl(&cfg),
        Align::decl(&cfg),
        CellKind::decl(&cfg),
        Row::decl(&cfg),
        Cell::decl(&cfg),
        BarCell::decl(&cfg),
        Hint::decl(&cfg),
        FormField::decl(&cfg),
        FieldKind::decl(&cfg),
        Choice::decl(&cfg),
        FormOp::decl(&cfg),
        QueueOp::decl(&cfg),
        ErrorCode::decl(&cfg),
        Scope::decl(&cfg),
        Attachment::decl(&cfg),
        Decision::decl(&cfg),
        ApproveScope::decl(&cfg),
        ChatsListResult::decl(&cfg),
        SessionResult::decl(&cfg),
        SendResult::decl(&cfg),
        SendState::decl(&cfg),
        SessionsListResult::decl(&cfg),
        QueueGetResult::decl(&cfg),
        CommandsListResult::decl(&cfg),
        CommandRunResult::decl(&cfg),
        AgentResult::decl(&cfg),
        UiItem::decl(&cfg),
        UiLoadResult::decl(&cfg),
        UiKeyResult::decl(&cfg),
        ClientDeclaration::decl(&cfg),
        ClientKind::decl(&cfg),
        Platform::decl(&cfg),
        Limits::decl(&cfg),
        Chip::decl(&cfg),
        BackendsListResult::decl(&cfg),
        BackendEntry::decl(&cfg),
        debug::TapFilter::decl(&cfg),
        debug::TapRecord::decl(&cfg),
        debug::TapKind::decl(&cfg),
        view::Node::decl(&cfg),
        view::Op::decl(&cfg),
        view::Surface::decl(&cfg),
        view::EventKind::decl(&cfg),
        view::ViewCaps::decl(&cfg),
        view::Color::decl(&cfg),
        view::EventResult::decl(&cfg),
    ];
    let mut out = format!(
        "{HEADER}\nexport const PROTOCOL = {PROTOCOL}\nexport const MIN_PROTOCOL = {MIN_PROTOCOL}\n"
    );
    for decl in decls {
        out.push_str(&format!("\nexport {}\n", tidy(&decl)));
    }
    out
}

/// ts-rs writes a declaration on one line with doc comments inside. This
/// drops the comments, puts each member of a union on its own line, and
/// each field of a plain object.
fn tidy(decl: &str) -> String {
    let mut text = decl.to_string();
    while let Some(start) = text.find("/**") {
        let end = text[start..]
            .find("*/")
            .map_or(text.len(), |e| start + e + 2);
        text.replace_range(start..end, "");
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (head, body) = text.split_once(" = ").unwrap_or((&text, ""));
    let body = body.trim_end_matches(';').trim();
    let members = split_top(body, '|');
    if members.len() > 1 && body.contains('{') {
        let lines: Vec<String> = members
            .iter()
            .map(|m| format!("  | {}", object(m)))
            .collect();
        return format!("{head} =\n{}", lines.join("\n"));
    }
    if let Some(inner) = body.strip_prefix('{').and_then(|b| b.strip_suffix('}')) {
        let fields: Vec<String> = split_top(inner, ',')
            .iter()
            .filter(|f| !f.is_empty())
            .map(|f| format!("  {f},"))
            .collect();
        return format!("{head} = {{\n{}\n}};", fields.join("\n"));
    }
    format!("{head} = {body};")
}

/// An object type on one line: `{ a: string, b: number }`.
fn object(text: &str) -> String {
    match text.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
        Some(inner) => {
            let fields: Vec<String> = split_top(inner, ',')
                .into_iter()
                .filter(|f| !f.is_empty())
                .collect();
            format!("{{ {} }}", fields.join(", "))
        }
        None => text.to_string(),
    }
}

/// `text` split at `separator` outside brackets and strings, trimmed.
fn split_top(text: &str, separator: char) -> Vec<String> {
    let (mut parts, mut current) = (Vec::new(), String::new());
    let (mut depth, mut quoted) = (0i32, false);
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '{' | '<' | '(' | '[' if !quoted => depth += 1,
            '}' | '>' | ')' | ']' if !quoted => depth -= 1,
            c if c == separator && depth == 0 && !quoted => {
                parts.push(current.trim().to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    parts.push(current.trim().to_string());
    parts
}

#[test]
fn protocol_ts_is_current() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    let wanted = generate();
    let write = std::env::var_os("H7_WRITE_PROTOCOL_TS").is_some();
    let mut stale = Vec::new();
    for output in OUTPUTS {
        let path = root.join(output);
        if write {
            fs::write(&path, &wanted).unwrap();
        }
        let found = fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        if found != wanted {
            stale.push(output);
        }
    }
    assert!(
        stale.is_empty(),
        "stale: {}; regenerate {} with \
         `H7_WRITE_PROTOCOL_TS=1 cargo test -p h7-protocol protocol_ts`",
        stale.join(", "),
        OUTPUTS.join(" and ")
    );
}
