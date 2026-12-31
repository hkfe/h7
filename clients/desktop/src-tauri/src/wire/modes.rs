//! What the modes of the coding agents allow, as the server's catalog says
//! (`Choice.risk`), so that a new agent's modes are asked about without a
//! new app. The names of Claude Code's own are known without it.

use std::collections::HashMap;

use crate::wire::pb::{self, Value};

/// The mode that asks for nothing, in small letters.
pub const NO_APPROVALS: &str = "bypasspermissions";
/// The option of a model that is its mode.
pub const MODE: &str = "mode";

/// The most models kept: past that all are read again.
const MOST: usize = 1024;

/// `Risk` (catalog.toml).
const NORMAL: u64 = 1;
pub const BYPASS: u64 = 3;

/// How much a mode lets the agent do without asking.
#[derive(Debug, PartialEq, Eq)]
pub enum Risk<'a> {
    Normal,
    /// It asks less, or the server says nothing of it. What the server calls it.
    Asks(&'a str),
    /// It asks for nothing.
    Bypass,
}

#[derive(Debug)]
struct Listed {
    value: String,
    label: String,
    risk: u64,
}

/// The modes of each model, by the address of its `Model` node.
#[derive(Debug, Default)]
pub struct Modes(HashMap<String, Vec<Listed>>);

impl Modes {
    /// The `options` of a `Model` node, a tree `Value`: items = 9, each a
    /// `Value` (items = 1) with an `Option` in raw = 6.
    pub fn hear(&mut self, model: &str, value: &[u8]) {
        if self.0.len() >= MOST && !self.0.contains_key(model) {
            self.0.clear();
        }
        let items = pb::bytes_at(value, 9).and_then(pb::fields);
        let modes = (items.unwrap_or_default().into_iter())
            .filter_map(|(field, item)| match (field, item) {
                (1, Value::Bytes(item)) => pb::bytes_at(item, 6).and_then(modes_of).ok(),
                _ => None,
            })
            .flatten()
            .collect();
        self.0.insert(model.to_owned(), modes);
    }

    pub fn forget(&mut self, model: &str) {
        self.0.remove(model);
    }

    fn listed(&self, mode: &str) -> impl Iterator<Item = &Listed> {
        (self.0.values().flatten()).filter(move |one| one.value.eq_ignore_ascii_case(mode))
    }

    /// The mode asks for nothing, with any agent that has one of this name.
    pub fn bypass(&self, mode: &str) -> bool {
        mode.eq_ignore_ascii_case(NO_APPROVALS) || self.listed(mode).any(|one| one.risk >= BYPASS)
    }

    /// The worst that an agent's mode of this name allows. The page names
    /// the agent, so its word on which one is not taken.
    pub fn risk<'a>(&'a self, mode: &'a str) -> Risk<'a> {
        if self.bypass(mode) {
            return Risk::Bypass;
        }
        let worst = self.listed(mode).max_by_key(|one| one.risk);
        match worst {
            // Claude Code's, also before its models are listed.
            None if matches!(mode, "default" | "plan") => Risk::Normal,
            Some(one) if one.risk <= NORMAL => Risk::Normal,
            Some(one) if !one.label.is_empty() => Risk::Asks(&one.label),
            _ => Risk::Asks(mode),
        }
    }
}

/// The choices of an `Option` (id = 1, choices = 5: value = 1, label = 2,
/// risk = 4) that is the mode; none of another one.
fn modes_of(option: &[u8]) -> Result<Vec<Listed>, pb::Bad> {
    if pb::text_at(option, 1)? != MODE {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for (field, value) in pb::fields(option)? {
        if let (5, Value::Bytes(choice)) = (field, value) {
            out.push(Listed {
                value: pb::text_at(choice, 1)?.to_owned(),
                label: pb::text_at(choice, 2)?.to_owned(),
                risk: pb::uint_at(choice, 4)?,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::wire::pb::{put_bytes, put_uint};

    /// The `Value` of a `Model` node's `options`: its mode, each choice with
    /// its label and risk.
    pub fn options(modes: &[(&str, &str, u64)]) -> Vec<u8> {
        let mut option = Vec::new();
        put_bytes(&mut option, 1, MODE.as_bytes());
        for (value, label, risk) in modes {
            let mut choice = Vec::new();
            put_bytes(&mut choice, 1, value.as_bytes());
            put_bytes(&mut choice, 2, label.as_bytes());
            put_uint(&mut choice, 4, *risk);
            put_bytes(&mut option, 5, &choice);
        }
        let mut item = Vec::new();
        put_bytes(&mut item, 6, &option);
        let mut items = Vec::new();
        put_bytes(&mut items, 1, &item);
        let mut value = Vec::new();
        put_bytes(&mut value, 9, &items);
        value
    }

    #[test]
    fn a_mode_is_as_risky_as_the_server_says_whatever_its_name() {
        let mut modes = Modes::default();
        assert_eq!(modes.risk("bypassPermissions"), Risk::Bypass);
        assert_eq!(modes.risk("plan"), Risk::Normal);
        // Not listed: not known.
        assert_eq!(modes.risk("yolo"), Risk::Asks("yolo"));
        let gemini = [
            ("default", "Default", 0),
            ("autoEdit", "Auto edit", 2),
            ("yolo", "YOLO", 3),
        ];
        modes.hear("gemini", &options(&gemini));
        assert_eq!(modes.risk("default"), Risk::Normal);
        assert_eq!(modes.risk("autoEdit"), Risk::Asks("Auto edit"));
        assert_eq!(modes.risk("YOLO"), Risk::Bypass);
        assert!(modes.bypass("yolo") && !modes.bypass("autoEdit"));
        // Two agents with a mode of one name: the worst of them counts.
        modes.hear(
            "other",
            &options(&[("autoEdit", "Edits", 1), ("default", "Free", 2)]),
        );
        assert_eq!(modes.risk("autoEdit"), Risk::Asks("Auto edit"));
        assert_eq!(modes.risk("default"), Risk::Asks("Free"));
        modes.forget("other");
        assert_eq!(modes.risk("default"), Risk::Normal);
    }
}
