//! `[backends.<id>] enabled` in `config.toml` (docs/reference/backends.md), as in
//! 0.5: Claude Code always runs; every other backend this build ships
//! (Codex, Gemini CLI, OpenCode, any ACP agent) is experimental and off
//! until its table says `enabled = true`. An off backend is never probed
//! or started: the catalog shows it disabled, with how to turn it on, and
//! no thread can start on it.

use std::collections::BTreeSet;
use std::path::Path;

use h7_services_api::pb::backends as b;

/// The backend that is always on.
pub const ALWAYS_ON: &str = "claude";

/// Which backends `config.toml` turns on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Switches {
    on: BTreeSet<String>,
}

impl Switches {
    /// `<home>/config.toml`'s switches. A missing file, or one that does
    /// not parse, turns nothing on (the server's config check reports a
    /// bad file).
    pub fn read(home: &Path) -> Switches {
        std::fs::read_to_string(home.join("config.toml"))
            .map(|text| Switches::parse(&text))
            .unwrap_or_default()
    }

    /// The switches of `config.toml` text: each `[backends.<id>]` table
    /// with `enabled = true`. Any other value leaves it off.
    pub fn parse(text: &str) -> Switches {
        let Ok(table) = text.parse::<toml::Table>() else {
            return Switches::default();
        };
        let on = table
            .get("backends")
            .and_then(toml::Value::as_table)
            .map(|backends| {
                backends
                    .iter()
                    .filter(|(_, row)| {
                        row.get("enabled").and_then(toml::Value::as_bool) == Some(true)
                    })
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        Switches { on }
    }

    /// Whether backend `id` may be probed and run.
    pub fn enabled(&self, id: &str) -> bool {
        id == ALWAYS_ON || self.on.contains(id)
    }

    /// Why `id` is off, for the person: 0.5's words.
    pub fn off_reason(id: &str) -> String {
        format!("experimental: set enabled = true under [backends.{id}] in config.toml")
    }

    /// Fills in a `backends.list` entry's `enabled`, `experimental` and
    /// `why`, as 0.5's backend list did.
    pub fn mark(&self, info: &mut b::BackendInfo) {
        let on = self.enabled(&info.id);
        info.enabled = Some(on);
        info.experimental = Some(info.id != ALWAYS_ON);
        info.why = (!on).then(|| Switches::off_reason(&info.id));
    }
}
