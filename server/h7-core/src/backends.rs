//! The agent CLIs a thread can run on: Claude Code always, and the Codex
//! CLI, the Gemini CLI, OpenCode and any ACP agent once enabled in
//! `config.toml`:
//!
//! ```toml
//! [backends.codex]
//! enabled = true            # experimental: off by default
//! program = "codex"         # default: on the PATH
//!
//! [backends.my-agent]
//! kind = "acp"
//! command = ["my-agent", "--acp"]
//! env = { MY_AGENT_QUIET = "1" }
//! enabled = true
//! ```
//!
//! Listing never runs a program: whether one is installed is asked only
//! when a thread starts on it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_acp::AcpBackend;
use h7_backend::Backend;
use h7_claude::ClaudeBackend;
use h7_codex::CodexBackend;
use serde::Deserialize;

/// The backend every thread runs on unless it names another.
pub const DEFAULT: &str = "claude";

/// One `[backends.<id>]` table of `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackendConfig {
    /// `acp` for an agent that is not built in.
    pub kind: Option<String>,
    /// Its name for people (custom agents).
    pub name: Option<String>,
    /// The program of a built-in backend.
    pub program: Option<PathBuf>,
    /// A custom agent's program and arguments.
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub enabled: Option<bool>,
}

/// What the `/backend` picker shows of one backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendInfo {
    pub id: String,
    pub name: String,
    /// A thread can start on it.
    pub enabled: bool,
    /// Its driver is not proven against the real CLI yet.
    pub experimental: bool,
    /// Why it is not enabled, for the user.
    pub why: Option<String>,
}

struct Entry {
    backend: Arc<dyn Backend>,
    enabled: bool,
    experimental: bool,
}

/// Every backend H7 knows, by id.
pub struct Backends {
    by_id: BTreeMap<String, Entry>,
}

impl Backends {
    /// The backends of `config.toml`'s `[backends]` table. `claude` is
    /// the `claude` to run. A table that cannot be used is left out, with
    /// its error in the second value.
    pub fn from_table(claude: &Path, table: Option<&toml::Value>) -> (Backends, Vec<String>) {
        let mut errors = Vec::new();
        let mut configs: BTreeMap<String, BackendConfig> = BTreeMap::new();
        if let Some(table) = table {
            match table.as_table() {
                Some(table) => {
                    for (id, value) in table {
                        match value.clone().try_into::<BackendConfig>() {
                            Ok(config) => {
                                configs.insert(id.clone(), config);
                            }
                            Err(e) => errors.push(format!("[backends.{id}]: {e}")),
                        }
                    }
                }
                None => errors.push("backends must be a table of [backends.<id>]".into()),
            }
        }
        let mut by_id = BTreeMap::new();
        let config_of = |id: &str| configs.get(id).cloned().unwrap_or_default();
        let claude_config = config_of("claude");
        by_id.insert(
            "claude".to_string(),
            Entry {
                backend: Arc::new(ClaudeBackend::new(
                    claude_config
                        .program
                        .unwrap_or_else(|| claude.to_path_buf()),
                )),
                // Claude Code cannot be turned off: it is the default.
                enabled: true,
                experimental: false,
            },
        );
        let codex = config_of("codex");
        by_id.insert(
            "codex".into(),
            Entry {
                backend: Arc::new(CodexBackend::new(
                    codex.program.clone().unwrap_or_else(|| on_path("codex")),
                )),
                enabled: codex.enabled == Some(true),
                experimental: true,
            },
        );
        let gemini = config_of("gemini");
        by_id.insert(
            "gemini".into(),
            Entry {
                backend: Arc::new(AcpBackend::gemini(gemini.program.clone())),
                enabled: gemini.enabled == Some(true),
                experimental: true,
            },
        );
        let opencode = config_of("opencode");
        by_id.insert(
            "opencode".into(),
            Entry {
                backend: Arc::new(AcpBackend::opencode(opencode.program.clone())),
                enabled: opencode.enabled == Some(true),
                experimental: true,
            },
        );
        for (id, config) in &configs {
            if by_id.contains_key(id) {
                if config.kind.is_some() || !config.command.is_empty() {
                    errors.push(format!(
                        "[backends.{id}]: {id} is built in; set only program and enabled"
                    ));
                }
                continue;
            }
            match custom(id, config) {
                Ok(entry) => {
                    by_id.insert(id.clone(), entry);
                }
                Err(e) => errors.push(format!("[backends.{id}]: {e}")),
            }
        }
        (Backends { by_id }, errors)
    }

    /// The backend `id`, if a thread may start on it.
    pub fn get(&self, id: &str) -> Option<Arc<dyn Backend>> {
        (self.by_id.get(id))
            .filter(|e| e.enabled)
            .map(|e| Arc::clone(&e.backend))
    }

    /// Claude Code.
    pub fn default_backend(&self) -> Arc<dyn Backend> {
        match self.by_id.get(DEFAULT) {
            Some(entry) => Arc::clone(&entry.backend),
            None => Arc::new(ClaudeBackend::new("claude")),
        }
    }

    /// Every backend, Claude Code first, then by id.
    pub fn list(&self) -> Vec<BackendInfo> {
        let mut list: Vec<BackendInfo> = (self.by_id.iter())
            .map(|(id, entry)| BackendInfo {
                id: id.clone(),
                name: entry.backend.name().into(),
                enabled: entry.enabled,
                experimental: entry.experimental,
                why: (!entry.enabled).then(|| {
                    format!("experimental: set enabled = true under [backends.{id}] in config.toml")
                }),
            })
            .collect();
        list.sort_by_key(|info| (info.id != DEFAULT, info.id.clone()));
        list
    }
}

fn custom(id: &str, config: &BackendConfig) -> Result<Entry, String> {
    match config.kind.as_deref() {
        Some("acp") => {}
        Some(other) => return Err(format!("unknown kind {other:?}; the only kind is \"acp\"")),
        None => return Err("not built in: set kind = \"acp\" and command".into()),
    }
    if config.command.is_empty() {
        return Err("an acp agent needs command = [\"program\", \"args\"...]".into());
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("an id is letters, digits, - and _".into());
    }
    let env: Vec<(String, String)> = config.env.clone().into_iter().collect();
    let name = config.name.clone().unwrap_or_else(|| id.to_string());
    Ok(Entry {
        backend: Arc::new(AcpBackend::custom(id, &name, &config.command, &env)),
        enabled: config.enabled == Some(true),
        experimental: true,
    })
}

fn on_path(name: &str) -> PathBuf {
    h7_backend::proc::on_path(name, cfg!(windows), std::env::var_os("PATH"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backends(text: &str) -> (Backends, Vec<String>) {
        let value: toml::Value = toml::from_str(text).unwrap();
        Backends::from_table(Path::new("claude"), value.get("backends"))
    }

    #[test]
    fn claude_is_always_there_and_the_others_wait_to_be_enabled() {
        let (backends, errors) = backends("");
        assert!(errors.is_empty(), "{errors:?}");
        let list = backends.list();
        let ids: Vec<&str> = list.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["claude", "codex", "gemini", "opencode"]);
        assert!(list[0].enabled && !list[0].experimental && list[0].why.is_none());
        for info in &list[1..] {
            assert!(!info.enabled && info.experimental, "{info:?}");
            assert!(
                info.why
                    .as_deref()
                    .is_some_and(|w| w.contains("enabled = true"))
            );
        }
        assert!(backends.get("claude").is_some());
        assert!(backends.get("codex").is_none());
        assert_eq!(backends.default_backend().id(), "claude");
    }

    #[test]
    fn a_built_in_backend_is_enabled_by_config() {
        let (backends, errors) = backends(
            "[backends.codex]\nenabled = true\nprogram = \"/opt/codex\"\n\
             [backends.gemini]\nenabled = false\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            backends
                .get("codex")
                .map(|b| b.name().to_string())
                .as_deref(),
            Some("Codex CLI")
        );
        assert!(backends.get("gemini").is_none());
    }

    #[test]
    fn a_custom_acp_agent_takes_three_lines() {
        let (backends, errors) = backends(
            "[backends.my-agent]\nkind = \"acp\"\ncommand = [\"my-agent\", \"--acp\"]\n\
             enabled = true\nname = \"My agent\"\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
        let agent = backends.get("my-agent").unwrap();
        assert_eq!(agent.name(), "My agent");
        assert!(
            backends
                .list()
                .iter()
                .any(|b| b.id == "my-agent" && b.experimental)
        );
    }

    #[test]
    fn unusable_tables_are_left_out_with_a_reason() {
        let (backends, errors) = backends(
            "[backends.a]\ncommand = [\"x\"]\n\
             [backends.b]\nkind = \"http\"\ncommand = [\"x\"]\n\
             [backends.c]\nkind = \"acp\"\n\
             [backends.d]\nkind = \"acp\"\ncommand = [\"x\"]\ntypo = 1\n\
             [backends.codex]\nkind = \"acp\"\ncommand = [\"x\"]\n",
        );
        assert_eq!(errors.len(), 5, "{errors:?}");
        for id in ["a", "b", "c", "d"] {
            assert!(backends.get(id).is_none(), "{id}");
            assert!(!backends.list().iter().any(|b| b.id == id), "{id}");
        }
        assert!(errors.iter().any(|e| e.contains("built in")), "{errors:?}");
        let (_, errors) = backends("backends = 3\n");
        assert_eq!(errors.len(), 1);
    }

    #[test]
    fn claude_can_be_pointed_at_another_program_but_not_disabled() {
        let (backends, _) = backends("[backends.claude]\nenabled = false\n");
        assert!(backends.get("claude").is_some());
    }
}
