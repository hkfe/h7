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
//!
//! Claude Code runs `[backends.claude] program` if set, else the top-level
//! `claude`, else `claude` on the PATH: new, reopened, restored, forked and
//! plugin sessions all take it from here ([`Backends::claude_program`]).
//!
//! `default_backend` names the backend of new threads. One that is not a
//! string, names no backend, is not enabled or whose table cannot be used
//! leaves new threads on Claude Code, with a warning
//! ([`Backends::resolve_default`]).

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

/// The backends H7 knows without a `kind`.
const BUILT_IN: &[&str] = &["claude", "codex", "gemini", "opencode"];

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
    claude_program: PathBuf,
}

/// The backends of a `config.toml` and the one new threads start on.
pub struct Resolved {
    pub registry: Backends,
    /// The backend of new threads.
    pub default: Arc<dyn Backend>,
    /// Why new threads are on Claude Code and not on `default_backend`'s
    /// backend, for the user.
    pub fallback: Option<String>,
    /// Every problem with the settings, for the server log.
    pub warnings: Vec<String>,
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
                        // Serde would take an array as the fields in order.
                        if !value.is_table() {
                            errors.push(format!("[backends.{id}]: must be a table"));
                            continue;
                        }
                        match value.clone().try_into::<BackendConfig>() {
                            // A built-in one only takes program and enabled:
                            // anything else leaves the whole table out.
                            Ok(config)
                                if BUILT_IN.contains(&id.as_str())
                                    && (config.kind.is_some() || !config.command.is_empty()) =>
                            {
                                errors.push(format!(
                                    "[backends.{id}]: {id} is built in; set only program and enabled"
                                ));
                            }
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
        let claude_program = (config_of("claude").program).unwrap_or_else(|| claude.to_path_buf());
        by_id.insert(
            "claude".to_string(),
            Entry {
                backend: Arc::new(ClaudeBackend::new(claude_program.clone())),
                // Claude Code cannot be turned off: it is the default.
                enabled: true,
                experimental: false,
            },
        );
        // Only an enabled one is looked for on PATH: listing never waits
        // on a slow folder of PATH.
        let program = |id: &str| -> (Option<PathBuf>, bool) {
            let config = config_of(id);
            let enabled = config.enabled == Some(true);
            let program = config
                .program
                .or_else(|| (!enabled).then(|| PathBuf::from(id)));
            (program, enabled)
        };
        let (codex, enabled) = program("codex");
        by_id.insert(
            "codex".into(),
            Entry {
                backend: Arc::new(CodexBackend::new(codex.unwrap_or_else(|| on_path("codex")))),
                enabled,
                experimental: true,
            },
        );
        let (gemini, enabled) = program("gemini");
        by_id.insert(
            "gemini".into(),
            Entry {
                backend: Arc::new(AcpBackend::gemini(gemini)),
                enabled,
                experimental: true,
            },
        );
        let (opencode, enabled) = program("opencode");
        by_id.insert(
            "opencode".into(),
            Entry {
                backend: Arc::new(AcpBackend::opencode(opencode)),
                enabled,
                experimental: true,
            },
        );
        for (id, config) in &configs {
            if by_id.contains_key(id) {
                continue;
            }
            match custom(id, config) {
                Ok(entry) => {
                    by_id.insert(id.clone(), entry);
                }
                Err(e) => errors.push(format!("[backends.{id}]: {e}")),
            }
        }
        let backends = Backends {
            by_id,
            claude_program,
        };
        (backends, errors)
    }

    /// The backends of `config.toml` settings `settings` (all of the
    /// file), and the backend of new threads (see
    /// [`Backends::resolve_default`]). `claude` is the top-level `claude`.
    pub fn resolve(claude: &Path, settings: &toml::Table) -> Resolved {
        let (registry, errors) = Backends::from_table(claude, settings.get("backends"));
        let (default, fallback) =
            registry.resolve_default(settings.get("default_backend"), &errors);
        let mut warnings: Vec<String> = (errors.iter())
            .map(|e| format!("config.toml: {e}"))
            .collect();
        if let Some(fallback) = &fallback {
            warnings.push(fallback.clone());
        }
        Resolved {
            registry,
            default,
            fallback,
            warnings,
        }
    }

    /// The backend new threads start on: `default_backend`'s (`selected`)
    /// if a thread may start on it, else Claude Code with why, for the
    /// user. `errors` are those [`Backends::from_table`] gave.
    pub fn resolve_default(
        &self,
        selected: Option<&toml::Value>,
        errors: &[String],
    ) -> (Arc<dyn Backend>, Option<String>) {
        let claude = self.default_backend();
        let id = match selected {
            None => return (claude, None),
            Some(toml::Value::String(id)) => id.as_str(),
            Some(other) => {
                let why = format!(
                    "default_backend must be a string such as \"codex\", not a {}",
                    other.type_str()
                );
                return (claude, Some(fallback(&why)));
            }
        };
        if let Some(backend) = self.get(id) {
            return (backend, None);
        }
        let table = format!("[backends.{id}]");
        // Its own table, or the whole [backends], cannot be used.
        let broken =
            |e: &&String| e.starts_with(&format!("{table}:")) || e.starts_with("backends ");
        let why = match errors.iter().find(broken) {
            Some(error) => format!("default_backend {id:?} cannot be used: {error}"),
            None if self.by_id.contains_key(id) => {
                format!("default_backend {id:?} is not enabled: set enabled = true under {table}")
            }
            None => format!("default_backend {id:?} is not a backend H7 knows"),
        };
        (claude, Some(fallback(&why)))
    }

    /// The program Claude Code sessions run.
    pub fn claude_program(&self) -> &Path {
        &self.claude_program
    }

    /// The backend `id`, if a thread may start on it.
    pub fn get(&self, id: &str) -> Option<Arc<dyn Backend>> {
        (self.by_id.get(id))
            .filter(|e| e.enabled)
            .map(|e| Arc::clone(&e.backend))
    }

    /// A configured driver, even when disabled. Restored sessions keep
    /// their identity and transcript; starting them still checks enabled.
    pub(crate) fn configured(&self, id: &str) -> Option<Arc<dyn Backend>> {
        self.by_id.get(id).map(|entry| Arc::clone(&entry.backend))
    }

    /// Claude Code.
    pub fn default_backend(&self) -> Arc<dyn Backend> {
        match self.by_id.get(DEFAULT) {
            Some(entry) => Arc::clone(&entry.backend),
            None => Arc::new(ClaudeBackend::new(self.claude_program.clone())),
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

fn fallback(why: &str) -> String {
    format!("config.toml: {why}; new threads use Claude Code")
}

fn custom(id: &str, config: &BackendConfig) -> Result<Entry, String> {
    match config.kind.as_deref() {
        Some("acp") => {}
        Some(other) => return Err(format!("unknown kind {other:?}; the only kind is \"acp\"")),
        None => return Err("not built in: set kind = \"acp\" and command".into()),
    }
    if config.command.first().is_none_or(|p| p.trim().is_empty()) {
        return Err("an acp agent needs command = [\"program\", \"args\"...]".into());
    }
    if id.is_empty()
        || !id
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

    fn parse(text: &str) -> (Backends, Vec<String>) {
        let value: toml::Value = toml::from_str(text).unwrap();
        Backends::from_table(Path::new("claude"), value.get("backends"))
    }

    #[test]
    fn claude_is_always_there_and_the_others_wait_to_be_enabled() {
        let (backends, errors) = parse("");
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
        let (backends, errors) = parse(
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
        let (backends, errors) = parse(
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
        let (backends, errors) = parse(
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
        let (_, errors) = parse("backends = 3\n");
        assert_eq!(errors.len(), 1);
    }

    #[test]
    fn claude_can_be_pointed_at_another_program_but_not_disabled() {
        let (backends, _) = parse("[backends.claude]\nenabled = false\n");
        assert!(backends.get("claude").is_some());
    }

    #[test]
    fn a_table_that_is_not_one_or_a_bad_built_in_override_changes_nothing() {
        let (registry, errors) = parse(
            "[backends]\nfoo = [\"acp\", \"Foo\", \"x\", [\"foo\"], {}, true]\n\
             [backends.codex]\nenabled = true\ncommand = [\"x\"]\n",
        );
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(registry.get("foo").is_none());
        assert!(
            registry.get("codex").is_none(),
            "the bad table is left out whole"
        );
    }

    #[test]
    fn a_blank_program_is_refused() {
        let (registry, errors) =
            parse("[backends.x]\nkind = \"acp\"\ncommand = [\" \"]\nenabled = true\n");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(registry.get("x").is_none());
    }

    fn resolve(text: &str) -> Resolved {
        let settings: toml::Table = toml::from_str(text).unwrap();
        Backends::resolve(Path::new("claude"), &settings)
    }

    #[test]
    fn a_default_backend_that_cannot_run_leaves_new_threads_on_claude_with_why() {
        for (text, why) in [
            ("default_backend = 'codx'\n", "not a backend H7 knows"),
            (
                "default_backend = 'codex'\n[backends.codex]\nprogram = 'x'\n",
                "set enabled = true under [backends.codex]",
            ),
            (
                "default_backend = 'codex'\n[backends.codex]\nenabled = true\nmodel = 'gpt-5'\n",
                "cannot be used: [backends.codex]: unknown field `model`",
            ),
            ("default_backend = 3\n", "must be a string"),
            ("default_backend = ['codex']\n", "must be a string"),
            (
                "default_backend = 'codex'\nbackends = 1\n",
                "cannot be used: backends must be a table",
            ),
        ] {
            let resolved = resolve(text);
            assert_eq!(resolved.default.id(), "claude", "{text}");
            let fallback = resolved.fallback.unwrap_or_default();
            assert!(fallback.contains(why), "{text}: {fallback}");
            assert!(
                fallback.contains("new threads use Claude Code"),
                "{fallback}"
            );
            assert!(resolved.warnings.contains(&fallback), "{text}");
        }
    }

    #[test]
    fn a_default_backend_that_can_run_is_used_without_a_warning() {
        for text in [
            "",
            "default_backend = 'claude'\n",
            "default_backend = 'codex'\n[backends.codex]\nenabled = true\n",
        ] {
            let resolved = resolve(text);
            assert!(resolved.fallback.is_none(), "{text}");
            assert!(resolved.warnings.is_empty(), "{text}");
        }
        let resolved = resolve("default_backend = 'codex'\n[backends.codex]\nenabled = true\n");
        assert_eq!(resolved.default.id(), "codex");
    }

    #[test]
    fn the_claude_program_is_backends_claude_program_else_the_top_level_one() {
        assert_eq!(resolve("").registry.claude_program(), Path::new("claude"));
        let resolved = resolve("[backends.claude]\nprogram = '/opt/claude'\n");
        assert_eq!(resolved.registry.claude_program(), Path::new("/opt/claude"));
        // A table that cannot be used changes nothing.
        let resolved = resolve("[backends.claude]\nprogram = '/opt/claude'\ntypo = 1\n");
        assert_eq!(resolved.registry.claude_program(), Path::new("claude"));
    }
}
