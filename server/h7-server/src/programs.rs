//! The programs `config.toml` names for the backends (docs/reference/backends.md):
//! `[backends.<id>] program`, and for `claude` the top-level `claude` when
//! its table names none. Threads start them (read again at each start, so
//! a change needs no restart) and `h7 bug` reports their versions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use h7_backend_contract::BackendManifest;

/// The program each backend runs instead of its own. An empty or
/// non-string value, or a `config.toml` that is missing or does not
/// parse, names nothing.
pub fn programs(home: &Path) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(home.join("config.toml")) else {
        return out;
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return out;
    };
    let named = |v: Option<&toml::Value>| {
        v.and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    };
    if let Some(backends) = table.get("backends").and_then(toml::Value::as_table) {
        for (id, row) in backends {
            if let Some(program) = named(row.as_table().and_then(|t| t.get("program"))) {
                out.insert(id.clone(), program);
            }
        }
    }
    if !out.contains_key("claude")
        && let Some(program) = named(table.get("claude"))
    {
        out.insert("claude".into(), program);
    }
    out
}

/// The program `config.toml` in `home` names for backend `id`, read now.
pub fn program_for(home: &Path, id: &str) -> Option<PathBuf> {
    programs(home).remove(id)
}

/// `manifest` with the program `config.toml` in `home` names for it: what a
/// sign-in or a status command of the backend runs, as its threads do.
pub fn with_program(home: &Path, mut manifest: BackendManifest) -> BackendManifest {
    if let Some(install) = &mut manifest.install
        && let Some(program) = program_for(home, &manifest.backend.id)
    {
        install.program = program.to_string_lossy().into_owned();
    }
    manifest
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A backend's own `program`, for claude the top-level `claude` when its table
    /// names none; empty or non-string values name nothing.
    #[test]
    fn backend_programs_come_from_config() {
        let rows: &[(&str, &[(&str, &str)])] = &[
            ("", &[]),
            ("not toml [", &[]),
            ("claude = \"/opt/claude\"\n", &[("claude", "/opt/claude")]),
            (
                "claude = \"/opt/old\"\n[backends.claude]\nprogram = \"/opt/new\"\n",
                &[("claude", "/opt/new")],
            ),
            (
                "[backends.codex]\nenabled = true\nprogram = 'C:\\tools\\codex.cmd'\n[backends.x]\nprogram = \" \"\n[backends.y]\nprogram = 3\n",
                &[("codex", r"C:\tools\codex.cmd")],
            ),
        ];
        for (config, want) in rows {
            let temp = tempfile::tempdir().unwrap();
            if !config.is_empty() {
                std::fs::write(temp.path().join("config.toml"), config).unwrap();
            }
            let want: BTreeMap<String, PathBuf> = want
                .iter()
                .map(|(id, p)| ((*id).to_string(), PathBuf::from(p)))
                .collect();
            assert_eq!(programs(temp.path()), want, "{config:?}");
        }
    }
}
