//! `[backends.<id>] enabled` in `config.toml` (docs/reference/backends.md).
//! No setting is needed to use a CLI you have installed: every backend
//! this build ships (Codex, Gemini CLI, OpenCode) is on unless its table
//! says `enabled = false`. An on backend is probed at start; one whose CLI
//! is missing or too old is offered disabled with what to install (see
//! [`crate::offers`]). Claude Code is always on. The generic ACP backend
//! (`acp`) runs whatever program the person names, so it is on once its
//! table names a `program` (or says `enabled = true`).
//!
//! An off backend is never probed or started: the catalog shows it
//! disabled, with why, and no thread can start on it.

use std::collections::BTreeSet;
use std::path::Path;

use h7_services_api::pb::backends as b;

/// The backend that is always on.
pub const ALWAYS_ON: &str = "claude";

/// The backend that runs the program the person names: on only once
/// `config.toml` names one.
pub const NAMED_ONLY: &str = "acp";

/// Which backends `config.toml` turns on or off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Switches {
    /// Tables with `enabled = true`.
    on: BTreeSet<String>,
    /// Tables with `enabled = false`.
    off: BTreeSet<String>,
    /// Tables that name a non-empty `program`.
    named: BTreeSet<String>,
}

impl Switches {
    /// `<home>/config.toml`'s switches. A missing file, or one that does
    /// not parse, sets nothing: every shipped backend is on (the server's
    /// config check reports a bad file).
    pub fn read(home: &Path) -> Switches {
        std::fs::read_to_string(home.join("config.toml"))
            .map(|text| Switches::parse(&text))
            .unwrap_or_default()
    }

    /// The switches of `config.toml` text: each `[backends.<id>]` table's
    /// `enabled` (only `true` and `false` count) and whether it names a
    /// `program`.
    pub fn parse(text: &str) -> Switches {
        let Ok(table) = text.parse::<toml::Table>() else {
            return Switches::default();
        };
        let mut switches = Switches::default();
        let Some(backends) = table.get("backends").and_then(toml::Value::as_table) else {
            return switches;
        };
        for (id, row) in backends {
            match row.get("enabled").and_then(toml::Value::as_bool) {
                Some(true) => {
                    switches.on.insert(id.clone());
                }
                Some(false) => {
                    switches.off.insert(id.clone());
                }
                None => {}
            }
            let named = row
                .get("program")
                .and_then(toml::Value::as_str)
                .is_some_and(|p| !p.trim().is_empty());
            if named {
                switches.named.insert(id.clone());
            }
        }
        switches
    }

    /// Whether backend `id` may be probed and run.
    pub fn enabled(&self, id: &str) -> bool {
        if id == ALWAYS_ON || self.on.contains(id) {
            return true;
        }
        if self.off.contains(id) {
            return false;
        }
        id != NAMED_ONLY || self.named.contains(id)
    }

    /// Why `id` is off, for the person, or `None` when it is on.
    pub fn why_off(&self, id: &str) -> Option<String> {
        if self.enabled(id) {
            None
        } else {
            Some(Switches::off_reason_for(id, self.off.contains(id)))
        }
    }

    /// Why `id` is off: turned off in `config.toml`, or (for
    /// [`NAMED_ONLY`]) no agent named yet.
    pub fn off_reason(id: &str) -> String {
        Switches::off_reason_for(id, id != NAMED_ONLY)
    }

    fn off_reason_for(id: &str, turned_off: bool) -> String {
        if turned_off {
            format!("turned off: enabled = false under [backends.{id}] in config.toml")
        } else {
            format!("no agent named: set program under [backends.{id}] in config.toml")
        }
    }

    /// Fills in a `backends.list` entry's `enabled`, `experimental` and
    /// `why`. Every backend but Claude Code is still experimental: its
    /// driver is tested against recorded or written fixtures only.
    pub fn mark(&self, info: &mut b::BackendInfo) {
        info.enabled = Some(self.enabled(&info.id));
        info.experimental = Some(info.id != ALWAYS_ON);
        info.why = self.why_off(&info.id);
    }
}
