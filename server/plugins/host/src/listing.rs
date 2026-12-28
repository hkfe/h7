//! What a plugin's manifest offers the catalog (spec 9.5): its
//! `[commands.<name>]` as catalog Commands and its `[settings.<key>]` as
//! catalog Options. The host lists every plugin it can start (eager, lazy
//! and stopped ones), so a lazy plugin's command is listed before it ever
//! ran: running that command is what wakes it.
//!
//! Sources are left empty: the catalog sets `plugin:<name>` itself.

use h7_services_api::pb::catalog::{Choice, Command, Option as CatOption, OptionKind};

use crate::manifest::{Kind, Manifest, Setting};

/// One plugin's offer to the catalog.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    /// `[commands]`, by name; the manifest has no args hint, so it is empty.
    pub commands: Vec<Command>,
    /// `[settings]`, in file order (the order of the settings form).
    pub options: Vec<CatOption>,
    /// The setting keys no Option kind can hold: lists, and secrets (a
    /// secret's value lives in secrets.toml, never in the settings form).
    pub left_out: Vec<String>,
}

/// The listing of `m`.
pub fn listing(m: &Manifest) -> Listing {
    let commands = m
        .commands
        .iter()
        .map(|(name, decl)| Command {
            name: name.clone(),
            description: decl.description.clone(),
            args_hint: String::new(),
            source: String::new(),
        })
        .collect();
    let mut options = Vec::new();
    let mut left_out = Vec::new();
    for s in &m.settings {
        match option(s) {
            Some(o) => options.push(o),
            None => left_out.push(s.key.clone()),
        }
    }
    Listing {
        commands,
        options,
        left_out,
    }
}

/// `s` as a catalog Option: bool is a toggle, int and float a number, enum
/// a choice, string, path and model text. A list or a secret has none.
pub fn option(s: &Setting) -> Option<CatOption> {
    if s.secret {
        return None;
    }
    let (kind, choices) = match &s.kind {
        Kind::Bool => (OptionKind::Toggle, Vec::new()),
        Kind::Int { .. } | Kind::Float { .. } => (OptionKind::Number, Vec::new()),
        Kind::String { .. } | Kind::Path { .. } | Kind::Model => (OptionKind::Text, Vec::new()),
        Kind::Enum { values, labels } => {
            let choices = values
                .iter()
                .enumerate()
                .map(|(i, v)| Choice {
                    value: v.clone(),
                    label: labels
                        .get(i)
                        .filter(|l| !l.trim().is_empty())
                        .unwrap_or(v)
                        .clone(),
                    help: String::new(),
                })
                .collect();
            (OptionKind::Choice, choices)
        }
        Kind::List { .. } => return None,
    };
    let label = if s.title.trim().is_empty() {
        s.key.clone()
    } else {
        s.title.clone()
    };
    Some(CatOption {
        id: s.key.clone(),
        label,
        help: s.help.clone().unwrap_or_default(),
        kind: kind as i32,
        choices,
        value: None,
        default: s.default.as_ref().and_then(text_of),
        enabled: true,
        reason: None,
        source: String::new(),
    })
}

/// A checked default as an Option value string.
fn text_of(v: &toml::Value) -> Option<String> {
    match v {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}
